//! 轻量版仅访问程序目录。由内核的串行工作线程独占此适配器。
use nexora_core::{Job, Preferences, Storage};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Portable {
    root: PathBuf,
    loaded: Option<String>,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn parse(text: &str) -> io::Result<Preferences> {
    let cfg = toml::from_str::<toml::Table>(text).map_err(|_| invalid())?;
    if cfg.len() != 3 || cfg.get("schema").and_then(toml::Value::as_integer) != Some(1) {
        return Err(invalid());
    }
    let dark = match cfg.get("theme").and_then(toml::Value::as_str) {
        Some("light") => false,
        Some("dark") => true,
        _ => return Err(invalid()),
    };
    let english = match cfg.get("language").and_then(toml::Value::as_str) {
        Some("zh-CN") => false,
        Some("en-US") => true,
        _ => return Err(invalid()),
    };
    Ok(Preferences { dark, english })
}

// 拒绝已有链接及 Windows 目录联接，避免把配置或日志写到其他位置。
fn local(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(invalid());
                }
            }
            if meta.is_symlink() {
                return Err(invalid());
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

impl Portable {
    pub fn beside_executable() -> io::Result<Self> {
        let mut root = std::env::current_exe()?;
        if !root.pop() {
            return Err(invalid());
        }
        Ok(Self { root, loaded: None })
    }
    fn settings(&self) -> PathBuf {
        self.root.join("settings.toml")
    }
    fn read(&self) -> io::Result<String> {
        let path = self.settings();
        local(&path)?;
        if path.metadata()?.len() > 16384 {
            return Err(invalid());
        }
        fs::read_to_string(path)
    }

    /// 独占新建后才能清理临时文件，绝不删除其他进程留下的同名文件。
    fn temporary(
        &self,
        body: &[u8],
        finish: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = self
            .root
            .join(format!(".nexora-{}.tmp", std::process::id()));
        let mut file = File::create_new(&path)?;
        let result = file.write_all(body).and_then(|_| file.sync_all());
        drop(file);
        let result = result.and_then(|_| finish(&path));
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => result,
        }
    }
}

impl Storage for Portable {
    fn load(&mut self) -> io::Result<Preferences> {
        match self.read() {
            Ok(text) => {
                let p = parse(&text)?;
                self.loaded = Some(text);
                Ok(p)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let p = Preferences::default();
                self.save(p)?;
                Ok(p)
            }
            Err(e) => Err(e),
        }
    }
    fn save(&mut self, p: Preferences) -> io::Result<()> {
        let theme = if p.dark { "dark" } else { "light" };
        let language = if p.english { "en-US" } else { "zh-CN" };
        let text = format!("schema = 1\ntheme = \"{theme}\"\nlanguage = \"{language}\"\n");
        self.temporary(text.as_bytes(), |temp| {
            // 未成功读取过的文件（包括未来版本）和外部修改都不能被默认设置覆盖。
            match (&self.loaded, self.read()) {
                (Some(old), Ok(value)) if old == &value => {}
                (None, Err(e)) if e.kind() == io::ErrorKind::NotFound => {}
                _ => return Err(invalid()),
            }
            fs::rename(temp, self.settings())
        })?;
        self.loaded = Some(text);
        Ok(())
    }
    fn check(&mut self) -> io::Result<()> {
        parse(&self.read()?)?;
        self.temporary(b"Nexora", |path| {
            if fs::read(path)? != b"Nexora" {
                return Err(invalid());
            }
            Ok(())
        })
    }
    fn record(&mut self, at: SystemTime, job: Job, success: bool) -> io::Result<()> {
        let dir = self.root.join("logs");
        local(&dir)?;
        fs::create_dir_all(&dir)?;
        let log = dir.join("nexora.log");
        local(&log)?;
        if log.try_exists()? && log.metadata()?.len() >= 1024 * 1024 {
            let old = dir.join("nexora.1.log");
            local(&old)?;
            fs::rename(&log, old)?;
        }
        let mut out = OpenOptions::new().create(true).append(true).open(log)?;
        let ms = at
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let op = match job {
            Job::Load => "settings.load",
            Job::Save(_) => "settings.save",
            Job::Check => "portable.check",
        };
        let status = if success { "ok" } else { "failed" };
        writeln!(out, "{ms} {op} {status}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(Portable);
    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("nexora-{}-{name}", std::process::id()));
            fs::create_dir(&root).unwrap();
            Self(Portable { root, loaded: None })
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0.root).unwrap();
        }
    }
    #[test]
    fn round_trip_and_check_leave_only_settings() {
        let store = &mut Fixture::new("save").0;
        assert_eq!(store.load().unwrap(), Preferences::default());
        let p = Preferences {
            dark: true,
            english: true,
        };
        store.save(p).unwrap();
        assert_eq!(store.load().unwrap(), p);
        store.check().unwrap();
        assert_eq!(fs::read_dir(&store.root).unwrap().count(), 1);
    }
    #[test]
    fn preserve_unknown_config_and_external_edits() {
        let store = &mut Fixture::new("invalid").0;
        for text in [
            "schema = 2",
            "broken",
            "schema = 1\ntheme = 'dark'\nlanguage = 'fr'",
        ] {
            fs::write(store.settings(), text).unwrap();
            assert!(store.load().is_err());
            assert!(store.save(Preferences::default()).is_err());
            assert_eq!(store.read().unwrap(), text);
        }
        fs::remove_file(store.settings()).unwrap();
        store.load().unwrap();
        fs::write(store.settings(), "# external").unwrap();
        assert!(store.save(Preferences::default()).is_err());
    }
    #[test]
    fn logs_are_bounded_and_do_not_include_settings() {
        let store = &mut Fixture::new("logs").0;
        store
            .record(UNIX_EPOCH, Job::Save(Preferences::default()), false)
            .unwrap();
        let path = store.root.join("logs/nexora.log");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "0 settings.save failed\n"
        );
        File::create(&path).unwrap().set_len(1024 * 1024).unwrap();
        store.record(UNIX_EPOCH, Job::Check, true).unwrap();
        assert!(store.root.join("logs/nexora.1.log").exists());
        assert_eq!(fs::read_to_string(path).unwrap(), "0 portable.check ok\n");
    }
}
