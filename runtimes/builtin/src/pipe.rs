//! 进程内可信内置模块使用的双向线程安全字节管道。

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
struct PipeInner {
    bytes: VecDeque<u8>,
    closed: bool,
}

#[derive(Clone, Default)]
pub(crate) struct PipeState {
    inner: Arc<(Mutex<PipeInner>, Condvar)>,
}

impl PipeState {
    pub(crate) fn close(&self) {
        let (lock, cv) = &*self.inner;
        if let Ok(mut inner) = lock.lock() {
            inner.closed = true;
            cv.notify_all();
        }
    }

    pub(crate) fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        let (lock, cv) = &*self.inner;
        let mut inner = lock
            .lock()
            .map_err(|_| io::Error::other("builtin pipe lock poisoned"))?;
        if inner.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "builtin pipe closed",
            ));
        }
        inner.bytes.extend(buf);
        cv.notify_all();
        Ok(())
    }

    pub(crate) fn read_chunk(&self, buf: &mut [u8]) -> io::Result<usize> {
        let (lock, cv) = &*self.inner;
        let mut inner = lock
            .lock()
            .map_err(|_| io::Error::other("builtin pipe lock poisoned"))?;
        loop {
            if !inner.bytes.is_empty() {
                let n = buf.len().min(inner.bytes.len());
                for slot in &mut buf[..n] {
                    *slot = inner.bytes.pop_front().unwrap_or(0);
                }
                return Ok(n);
            }
            if inner.closed {
                return Ok(0);
            }
            inner = cv
                .wait(inner)
                .map_err(|_| io::Error::other("builtin pipe lock poisoned"))?;
        }
    }
}

pub(crate) struct PipeWriter(PipeState);
pub(crate) struct PipeReader(PipeState);

pub(crate) fn memory_pipe() -> (PipeState, PipeWriter, PipeReader) {
    let state = PipeState::default();
    (state.clone(), PipeWriter(state.clone()), PipeReader(state))
}

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_chunk(buf)
    }
}
