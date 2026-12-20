//! 内置工作站命令。UI 只提交意图，IO 由可排空的工作线程持有。
pub use async_channel::Receiver;
use async_channel::{Sender, TrySendError};
use std::{io, thread, time::SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Tasks,
    Logs,
    Settings,
}

impl Page {
    pub fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Tasks => "tasks",
            Self::Logs => "logs",
            Self::Settings => "settings",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub dark: bool,
    pub english: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Load,
    Save(Preferences),
    Check,
}

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Open(Page),
    Run(Job),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Receipt {
    Opened(Page),
    Queued(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    UnknownPage,
    Busy,
    Stopped,
}

#[derive(Debug)]
pub enum Event {
    Started(u64, Job),
    Finished {
        id: u64,
        job: Job,
        at: SystemTime,
        result: io::Result<Preferences>,
        logged: bool,
    },
}

pub trait Storage: Send + 'static {
    fn load(&mut self) -> io::Result<Preferences>;
    fn save(&mut self, settings: Preferences) -> io::Result<()>;
    fn check(&mut self) -> io::Result<()>;
    /// 仅接收类型化事件，禁止把磁盘路径或设置内容写入日志。
    fn record(&mut self, at: SystemTime, job: Job, success: bool) -> io::Result<()>;
}

pub struct Commands {
    pages: Vec<Page>,
    queue: Sender<(u64, Job)>,
    next: u64,
}

impl Commands {
    pub fn register(&mut self, page: Page) -> bool {
        if self.pages.iter().any(|p| p.id() == page.id()) {
            return false;
        }
        self.pages.push(page);
        true
    }
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    pub fn dispatch(&mut self, command: Command) -> Result<Receipt, Rejected> {
        match command {
            Command::Open(page) if self.pages.contains(&page) => Ok(Receipt::Opened(page)),
            Command::Open(_) => Err(Rejected::UnknownPage),
            Command::Run(job) => {
                let id = self.next;
                self.queue.try_send((id, job)).map_err(|err| match err {
                    TrySendError::Full(_) => Rejected::Busy,
                    TrySendError::Closed(_) => Rejected::Stopped,
                })?;
                self.next += 1;
                Ok(Receipt::Queued(id))
            }
        }
    }
}

/// 入口在 GUI 事件循环返回后调用 shutdown，保存队列不会因窗口关闭而丢失。
pub struct Worker {
    queue: Sender<(u64, Job)>,
    events: Sender<Event>,
    handle: thread::JoinHandle<()>,
}

impl Worker {
    pub fn shutdown(self) -> thread::Result<()> {
        self.queue.close();
        // 事件循环已结束，解除可能被满事件队列阻塞的发送者。
        self.events.close();
        self.handle.join()
    }
}

pub fn start(mut storage: impl Storage) -> io::Result<(Commands, Receiver<Event>, Worker)> {
    let (queue, jobs) = async_channel::bounded(64);
    let (events, receiver) = async_channel::bounded(128);
    let output = events.clone();
    let handle = thread::Builder::new()
        .name("nexora-io".into())
        .spawn(move || {
            let mut current = Preferences::default();
            while let Ok((id, job)) = jobs.recv_blocking() {
                let _ = output.send_blocking(Event::Started(id, job));
                let result = match job {
                    Job::Load => storage.load(),
                    Job::Save(p) => storage.save(p).map(|_| p),
                    Job::Check => storage.check().map(|_| current),
                };
                if let Ok(p) = result.as_ref() {
                    current = *p;
                }
                let at = SystemTime::now();
                let logged = storage.record(at, job, result.is_ok()).is_ok();
                let _ = output.send_blocking(Event::Finished {
                    id,
                    job,
                    at,
                    result,
                    logged,
                });
            }
        })?;
    let mut commands = Commands {
        pages: Vec::new(),
        queue: queue.clone(),
        next: 1,
    };
    for page in [Page::Overview, Page::Tasks, Page::Logs, Page::Settings] {
        commands.register(page);
    }
    Ok((
        commands,
        receiver,
        Worker {
            queue,
            events,
            handle,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_queue_rejects_without_skipping_ids() {
        let (queue, jobs) = async_channel::bounded(1);
        let mut commands = Commands {
            pages: Vec::new(),
            queue,
            next: 1,
        };
        let check = Command::Run(Job::Check);
        assert_eq!(commands.dispatch(check), Ok(Receipt::Queued(1)));
        assert_eq!(commands.dispatch(check), Err(Rejected::Busy));
        jobs.try_recv().unwrap();
        assert_eq!(commands.dispatch(check), Ok(Receipt::Queued(2)));
    }

    struct Memory(Preferences);
    impl Storage for Memory {
        fn load(&mut self) -> io::Result<Preferences> {
            Ok(self.0)
        }
        fn save(&mut self, p: Preferences) -> io::Result<()> {
            self.0 = p;
            Ok(())
        }
        fn check(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
        fn record(&mut self, _: SystemTime, _: Job, _: bool) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn routing_rejects_duplicates_and_unknown_pages() {
        let (mut commands, _, worker) = start(Memory(Preferences::default())).unwrap();
        assert!(!commands.register(Page::Logs));
        assert_eq!(
            commands.dispatch(Command::Open(Page::Logs)),
            Ok(Receipt::Opened(Page::Logs))
        );
        commands.pages.clear();
        assert_eq!(
            commands.dispatch(Command::Open(Page::Logs)),
            Err(Rejected::UnknownPage)
        );
        worker.shutdown().unwrap();
        assert_eq!(
            commands.dispatch(Command::Run(Job::Check)),
            Err(Rejected::Stopped)
        );
    }

    #[test]
    fn ordered_jobs_survive_failure() {
        let (mut commands, rx, worker) = start(Memory(Preferences::default())).unwrap();
        let p = Preferences {
            dark: true,
            english: true,
        };
        for (index, job) in [Job::Save(p), Job::Check, Job::Load]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                commands.dispatch(Command::Run(job)),
                Ok(Receipt::Queued(index as u64 + 1))
            );
        }
        for id in 1..=3 {
            assert!(matches!(rx.recv_blocking(),Ok(Event::Started(n,_)) if n==id));
            let Event::Finished { id: n, result, .. } = rx.recv_blocking().unwrap() else {
                panic!()
            };
            assert_eq!(n, id);
            if id == 2 {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), p);
            }
        }
        worker.shutdown().unwrap();
    }
}
