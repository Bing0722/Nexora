//! 轻量版仅访问程序目录。由内核的串行工作线程独占此适配器。
mod state_db;

use nexora_core::{
    BackdropStyle, DEFAULT_PACKAGES_SCOPE, DEFAULT_PACKAGES_SOURCE, Job, PackageSnapshot,
    PluginSettings, Preferences, SnapshotStorageError, Storage, ThemePreset, ToastPlacement,
    normalize_custom_dirs, validate_proxy_url,
};
pub use state_db::STATE_DB_SCHEMA_VERSION;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Portable {
    root: PathBuf,
    loaded: Option<String>,
    state_db: state_db::StateDb,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        })
}

fn parse_plugins(value: Option<&toml::Value>) -> io::Result<BTreeMap<String, PluginSettings>> {
    let mut plugins = BTreeMap::new();
    let Some(raw_map) = value else {
        return Ok(plugins);
    };
    let table = raw_map.as_table().ok_or_else(invalid)?;
    for (plugin_id, entry) in table {
        if !valid_plugin_id(plugin_id) {
            return Err(invalid());
        }
        let cfg = entry.as_table().ok_or_else(invalid)?;
        if !cfg
            .keys()
            .all(|k| matches!(k.as_str(), "enabled" | "proxy" | "custom_dirs"))
        {
            return Err(invalid());
        }
        let enabled = match cfg.get("enabled") {
            None => true,
            Some(v) => v.as_bool().ok_or_else(invalid)?,
        };
        let proxy = match cfg.get("proxy") {
            None => None,
            Some(v) => {
                let s = v.as_str().ok_or_else(invalid)?;
                validate_proxy_url(s).map_err(|_| invalid())?
            }
        };
        let custom_dirs = match cfg.get("custom_dirs") {
            None => Vec::new(),
            Some(v) => {
                let arr = v.as_array().ok_or_else(invalid)?;
                if arr.len() > 32 {
                    return Err(invalid());
                }
                let mut raw_dirs = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item.as_str().ok_or_else(invalid)?;
                    if s.trim().is_empty()
                        || s.contains('\0')
                        || s.contains('\r')
                        || s.contains('\n')
                    {
                        return Err(invalid());
                    }
                    raw_dirs.push(s.to_owned());
                }
                normalize_custom_dirs(raw_dirs)
            }
        };
        let parsed = PluginSettings {
            enabled,
            proxy,
            custom_dirs,
        };
        if parsed != PluginSettings::default() {
            plugins.insert(plugin_id.clone(), parsed);
        }
    }
    Ok(plugins)
}

fn parse(text: &str) -> io::Result<Preferences> {
    let cfg = toml::from_str::<toml::Table>(text).map_err(|_| invalid())?;
    // 严格拒绝未知键，避免静默忽略未来字段或拼写错误。
    if !cfg.keys().all(|key| {
        matches!(
            key.as_str(),
            "schema"
                | "theme"
                | "language"
                | "backdrop"
                | "toast_placement"
                | "auto_check_updates"
                | "auto_download_updates"
                | "plugins"
        )
    }) {
        return Err(invalid());
    }
    if cfg.get("schema").and_then(toml::Value::as_integer) != Some(1) {
        return Err(invalid());
    }
    let theme = cfg
        .get("theme")
        .and_then(toml::Value::as_str)
        .and_then(ThemePreset::parse)
        .ok_or_else(invalid)?;
    let english = match cfg.get("language").and_then(toml::Value::as_str) {
        Some("zh-CN") => false,
        Some("en-US") => true,
        _ => return Err(invalid()),
    };
    // 旧版 3/4 键配置缺失新字段时平滑回落至默认值；存在时必须严格合法。
    let backdrop = match cfg.get("backdrop") {
        None => BackdropStyle::LiquidGlass,
        Some(value) => value
            .as_str()
            .and_then(BackdropStyle::parse)
            .ok_or_else(invalid)?,
    };
    let toast_placement = match cfg.get("toast_placement") {
        None => ToastPlacement::default(),
        Some(value) => value
            .as_str()
            .and_then(ToastPlacement::parse)
            .ok_or_else(invalid)?,
    };
    let auto_check_updates = match cfg.get("auto_check_updates") {
        None => true,
        Some(value) => value.as_bool().ok_or_else(invalid)?,
    };
    let auto_download_updates = match cfg.get("auto_download_updates") {
        None => false,
        Some(value) => value.as_bool().ok_or_else(invalid)?,
    };
    let plugins = parse_plugins(cfg.get("plugins"))?;
    Ok(Preferences {
        theme,
        backdrop,
        english,
        toast_placement,
        auto_check_updates,
        auto_download_updates,
        plugins,
    })
}

// 拒绝已有链接及 Windows 目录联接，避免把配置或日志写到其他位置。
pub(crate) fn local(path: &Path) -> io::Result<()> {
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
        let state_db = state_db::StateDb::new(root.clone());
        Ok(Self {
            root,
            loaded: None,
            state_db,
        })
    }
    /// 返回可执行文件所在便携数据根目录，供入口定位 `./updates` 与清理残留。
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn settings(&self) -> PathBuf {
        self.root.join("settings.toml")
    }
    fn read(&self) -> io::Result<String> {
        let path = self.settings();
        local(&path)?;
        if path.metadata()?.len() > 65536 {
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
                self.save(p.clone())?;
                Ok(p)
            }
            Err(e) => Err(e),
        }
    }
    fn save(&mut self, p: Preferences) -> io::Result<()> {
        let theme = p.theme.id();
        let backdrop = p.backdrop.id();
        let language = if p.english { "en-US" } else { "zh-CN" };
        let placement = p.toast_placement.id();
        let auto_check = p.auto_check_updates;
        let auto_download = p.auto_download_updates;
        let mut text = format!(
            "schema = 1\ntheme = \"{theme}\"\nbackdrop = \"{backdrop}\"\nlanguage = \"{language}\"\ntoast_placement = \"{placement}\"\nauto_check_updates = {auto_check}\nauto_download_updates = {auto_download}\n"
        );
        for (plugin_id, cfg) in &p.plugins {
            if cfg == &PluginSettings::default() {
                continue;
            }
            let key = toml::Value::String(plugin_id.clone()).to_string();
            text.push_str(&format!("\n[plugins.{key}]\nenabled = {}\n", cfg.enabled));
            if let Some(ref proxy) = cfg.proxy {
                let proxy_val = toml::Value::String(proxy.clone()).to_string();
                text.push_str(&format!("proxy = {proxy_val}\n"));
            }
            if !cfg.custom_dirs.is_empty() {
                let list: Vec<toml::Value> = cfg
                    .custom_dirs
                    .iter()
                    .map(|d| toml::Value::String(d.clone()))
                    .collect();
                let list_val = toml::Value::Array(list).to_string();
                text.push_str(&format!("custom_dirs = {list_val}\n"));
            }
        }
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
            Job::LoadViewSchema(_) => "view.schema.load",
            Job::LoadPackageSnapshot(_) => "snapshot.load",
            Job::SavePackageSnapshot(_) => "snapshot.save",
        };
        let status = if success { "ok" } else { "failed" };
        writeln!(out, "{ms} {op} {status}")
    }
    fn load_view_schema(&mut self, view_id: &str) -> io::Result<Option<String>> {
        // 严格限定视图标识字符集，杜绝路径穿越或逃离便携根目录。
        if view_id.is_empty()
            || !view_id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(invalid());
        }
        let dir = self.root.join("views");
        local(&dir)?;
        let path = dir.join(format!("{view_id}.json"));
        local(&path)?;
        let meta = match path.metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !meta.is_file() || meta.len() > 1024 * 1024 {
            return Err(invalid());
        }
        match fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn load_package_snapshot(&mut self) -> Result<Option<PackageSnapshot>, SnapshotStorageError> {
        self.state_db
            .load_active_snapshot(DEFAULT_PACKAGES_SOURCE, DEFAULT_PACKAGES_SCOPE)
    }
    fn load_package_snapshot_for(
        &mut self,
        source: &str,
    ) -> Result<Option<PackageSnapshot>, SnapshotStorageError> {
        self.state_db
            .load_active_snapshot(source, DEFAULT_PACKAGES_SCOPE)
    }
    fn save_package_snapshot(
        &mut self,
        snapshot: &PackageSnapshot,
    ) -> Result<u64, SnapshotStorageError> {
        self.state_db.save_snapshot(snapshot)
    }
    fn close(&mut self) {
        self.state_db.close();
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
            let state_db = state_db::StateDb::new(root.clone());
            Self(Portable {
                root,
                loaded: None,
                state_db,
            })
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
            theme: ThemePreset::Amethyst,
            backdrop: BackdropStyle::Acrylic,
            english: true,
            toast_placement: ToastPlacement::BottomLeft,
            auto_check_updates: false,
            auto_download_updates: true,
            plugins: BTreeMap::new(),
        };
        store.save(p.clone()).unwrap();
        assert_eq!(store.load().unwrap(), p);
        store.check().unwrap();
        assert_eq!(fs::read_dir(&store.root).unwrap().count(), 1);
    }

    #[test]
    fn loads_legacy_three_key_settings_with_liquid_glass_default() {
        let store = &mut Fixture::new("legacy").0;
        fs::write(
            store.settings(),
            "schema = 1\ntheme = \"dark\"\nlanguage = \"zh-CN\"\n",
        )
        .unwrap();
        assert_eq!(
            store.load().unwrap(),
            Preferences {
                theme: ThemePreset::Obsidian,
                backdrop: BackdropStyle::LiquidGlass,
                english: false,
                ..Preferences::default()
            }
        );

        fs::write(
            store.settings(),
            "schema = 1\ntheme = \"light\"\nlanguage = \"en-US\"\n",
        )
        .unwrap();
        assert_eq!(
            store.load().unwrap(),
            Preferences {
                theme: ThemePreset::Frost,
                backdrop: BackdropStyle::LiquidGlass,
                english: true,
                ..Preferences::default()
            }
        );

        fs::write(
            store.settings(),
            "schema = 1\ntheme = \"aurora\"\nbackdrop = \"mica\"\nlanguage = \"zh-CN\"\n",
        )
        .unwrap();
        assert_eq!(
            store.load().unwrap(),
            Preferences {
                theme: ThemePreset::Aurora,
                backdrop: BackdropStyle::Mica,
                english: false,
                ..Preferences::default()
            }
        );
    }

    #[test]
    fn preserve_unknown_config_and_external_edits() {
        let store = &mut Fixture::new("invalid").0;
        for text in [
            "schema = 2",
            "broken",
            "schema = 1\ntheme = 'dark'\nlanguage = 'fr'",
            "schema = 1\ntheme = 'unknown'\nlanguage = 'zh-CN'",
            "schema = 1\ntheme = 'obsidian'\nbackdrop = 'blur'\nlanguage = 'zh-CN'",
            "schema = 1\ntheme = 'obsidian'\nlanguage = 'zh-CN'\ntoast_placement = 'middle'",
            "schema = 1\ntheme = 'obsidian'\nlanguage = 'zh-CN'\nauto_check_updates = 'yes'",
            "schema = 1\ntheme = 'obsidian'\nlanguage = 'zh-CN'\nauto_download_updates = 1",
            "schema = 1\ntheme = 'obsidian'\nlanguage = 'zh-CN'\nextra = true",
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

    #[test]
    fn load_view_schema_handles_absent_valid_and_traversal_ids() {
        let store = &mut Fixture::new("view-schema").0;
        assert_eq!(store.load_view_schema("packages").unwrap(), None);
        assert!(store.load_view_schema("../settings").is_err());
        assert!(store.load_view_schema("Packages").is_err());
        assert!(store.load_view_schema("").is_err());

        let views_dir = store.root.join("views");
        fs::create_dir(&views_dir).unwrap();
        let schema = r#"{"type":"page","title":"测试","children":[]}"#;
        fs::write(views_dir.join("packages.json"), schema).unwrap();
        assert_eq!(
            store.load_view_schema("packages").unwrap().as_deref(),
            Some(schema)
        );
    }

    #[test]
    fn plugin_settings_round_trip_with_windows_paths_and_proxy() {
        let store = &mut Fixture::new("plugin-prefs").0;
        let mut prefs = Preferences::default();
        prefs.set_plugin_settings(
            "nexora.provider-npm",
            PluginSettings {
                enabled: false,
                proxy: Some("http://127.0.0.1:7890".to_owned()),
                custom_dirs: vec![
                    r"D:\Tools\node-custom".to_owned(),
                    r"C:\Users\demo\AppData\Roaming\npm".to_owned(),
                ],
            },
        );
        store.save(prefs.clone()).unwrap();
        assert_eq!(store.load().unwrap(), prefs);
    }

    #[test]
    fn rejects_unknown_plugin_key_and_proxy_with_credentials() {
        let store = &mut Fixture::new("plugin-invalid").0;
        for bad in [
            "schema = 1\ntheme = 'obsidian'\nlanguage = 'zh-CN'\n[plugins.\"nexora.provider-npm\"]\nunknown = true\n",
            "schema = 1\ntheme = 'obsidian'\nlanguage = 'zh-CN'\n[plugins.\"nexora.provider-npm\"]\nproxy = 'http://user:pass@127.0.0.1:7890'\n",
            "schema = 1\ntheme = 'obsidian'\nlanguage = 'zh-CN'\n[plugins.\"Bad ID\"]\nenabled = false\n",
            "schema = 1\ntheme = 'obsidian'\nlanguage = 'zh-CN'\n[plugins.\"nexora.provider-npm\"]\ncustom_dirs = ['']\n",
        ] {
            fs::write(store.settings(), bad).unwrap();
            assert!(store.load().is_err(), "应拒绝非法插件配置：{bad}");
            assert_eq!(store.read().unwrap(), bad);
        }
    }
}
