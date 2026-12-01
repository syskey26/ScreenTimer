use crate::model::{now_millis, Store};
use std::fs;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Storage {
    path: PathBuf,
}

impl Storage {
    pub fn new(directory: &Path) -> Result<Self, String> {
        fs::create_dir_all(directory)
            .map_err(|error| format!("无法创建数据目录 {}: {error}", directory.display()))?;
        Ok(Self {
            path: directory.join("state.json"),
        })
    }

    pub fn load(&self) -> Result<Store, String> {
        if !self.path.exists() {
            return Ok(Store::default());
        }
        let file = fs::File::open(&self.path)
            .map_err(|error| format!("无法读取本地数据 {}: {error}", self.path.display()))?;
        match serde_json::from_reader(BufReader::new(file)) {
            Ok(store) => Ok(store),
            Err(error) => {
                let backup = self
                    .path
                    .with_file_name(format!("state.corrupt.{}.json", now_millis()));
                fs::rename(&self.path, &backup).map_err(|rename_error| {
                    format!(
                        "本地数据损坏（{error}），且无法备份到 {}: {rename_error}",
                        backup.display()
                    )
                })?;
                eprintln!(
                    "ScreenTimer: 损坏的数据已备份到 {}，将从空数据重新启动：{error}",
                    backup.display()
                );
                Ok(Store::default())
            }
        }
    }

    pub fn save(&self, store: &Store) -> Result<(), String> {
        let directory = self.path.parent().ok_or("本地数据路径无效")?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory)
            .map_err(|error| format!("无法创建临时数据文件: {error}"))?;
        serde_json::to_writer(temporary.as_file_mut(), store)
            .map_err(|error| format!("无法序列化本地数据: {error}"))?;
        temporary
            .as_file_mut()
            .flush()
            .map_err(|error| format!("无法写入本地数据: {error}"))?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|error| format!("无法同步本地数据到磁盘: {error}"))?;
        temporary
            .persist(&self.path)
            .map_err(|error| format!("无法替换本地数据文件: {error}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trip_preserves_device_identity_and_groups() {
        let directory = tempfile::tempdir().expect("tempdir");
        let storage = Storage::new(directory.path()).expect("storage");
        let mut store = Store::default();
        store.settings.group_code = "123456".into();
        store.ensure_current_group().policy.idle_timeout_secs = 90;
        storage.save(&store).expect("save");
        let loaded = storage.load().expect("load");
        assert_eq!(loaded.device_id, store.device_id);
        assert_eq!(
            loaded
                .current_group()
                .expect("group")
                .policy
                .idle_timeout_secs,
            90
        );
    }
}
