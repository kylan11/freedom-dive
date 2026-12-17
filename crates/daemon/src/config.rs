use std::{
    env,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

fn variable(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty())
}
fn setting(name: &str) -> Option<String> {
    variable(&format!("FREEDOM_DIVE_{name}")).or_else(|| variable(&format!("FREEFALL_{name}")))
}
fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap_or_default())
}
fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
pub fn which(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| executable(path))
}
fn installed_panel(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.parent()?.join("share/freedom-dive/panel/shell.qml"))
}
pub fn panel() -> Result<PathBuf, String> {
    if let Some(dir) = variable("FREEDOM_DIVE_PANEL_DIR") {
        return Ok(PathBuf::from(dir).join("shell.qml"));
    }
    env::current_exe()
        .ok()
        .and_then(|exe| installed_panel(&exe))
        .into_iter()
        .chain([
            home().join(".local/share/freedom-dive/panel/shell.qml"),
            PathBuf::from("panel/shell.qml"),
        ])
        .find_map(|p| p.canonicalize().ok())
        .ok_or("cannot find panel/shell.qml".into())
}

#[cfg(test)]
#[test]
fn installed_panel_follows_the_daemon_prefix() {
    assert_eq!(
        installed_panel(Path::new("/opt/test/bin/freedom-dive")).unwrap(),
        Path::new("/opt/test/share/freedom-dive/panel/shell.qml")
    );
}
const OMNI_FILES: &[&str] = &[
    "Qwen3-Omni-30B-A3B-Instruct-IQ3_M.gguf",
    "Qwen3-Omni-30B-A3B-Instruct-Q4_K_M.gguf",
];

fn model_path(home: &Path, folder: &str, files: &[&str]) -> PathBuf {
    let installed = home.join(".local/share/freedom-dive/models").join(folder);
    let cache = home.join(".cache/freefall-phase2-models").join(folder);
    [&installed, &cache]
        .into_iter()
        .flat_map(|dir| files.iter().map(move |file| dir.join(file)))
        .find(|path| path.is_file())
        .unwrap_or_else(|| installed.join(files[0]))
}

fn model(name: &str, folder: &str, files: &[&str]) -> PathBuf {
    setting(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| model_path(&home(), folder, files))
}

fn server(home: &Path, llama_root: Option<&Path>, search_path: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    if let Some(root) = llama_root {
        let custom = root.join("build/bin/llama-server");
        if executable(&custom) {
            return Some(custom);
        }
    }
    let local = home.join(".local/share/freedom-dive/llama.cpp/build/bin/llama-server");
    executable(&local).then_some(local).or_else(search_path).or_else(|| {
        let legacy = home.join(".unsloth/llama.cpp/build/bin/llama-server");
        executable(&legacy).then_some(legacy)
    })
}

#[derive(Clone, Debug)]
pub struct Config {
    pub omni_bin: PathBuf,
    pub omni_model: PathBuf,
    pub omni_mmproj: PathBuf,
    pub llama_server: PathBuf,
    pub grounder_model: PathBuf,
    pub grounder_mmproj: PathBuf,
    pub gap_s: f64,
    pub chunk_ms: usize,
}
impl Config {
    pub fn discover() -> Result<Self, String> {
        let gap_s = variable("FREEDOM_DIVE_FRAME_GAP_S")
            .or_else(|| variable("FREEFALL_OMNI_FRAME_GAP_S"))
            .unwrap_or_else(|| "0.35".into())
            .parse::<f64>()
            .ok()
            .filter(|s| s.is_finite() && *s >= 0.)
            .ok_or("invalid frame gap")?;
        let chunk_ms = setting("OMNI_CHUNK_MS")
            .unwrap_or_else(|| "350".into())
            .parse::<usize>()
            .ok()
            .filter(|ms| (1..=60000).contains(ms))
            .ok_or("invalid audio chunk duration")?;
        let exe = env::current_exe().map_err(|e| e.to_string())?;
        let omni_bin = variable("FREEDOM_DIVE_OMNI_BIN")
            .map(PathBuf::from)
            .or_else(|| {
                [
                    exe.with_file_name("freedom-dive-omni"),
                    home().join(".local/bin/freedom-dive-omni"),
                    home().join(".cache/freedom-dive/bin/freedom-dive-omni"),
                ]
                .into_iter()
                .find(|p| executable(p))
            })
            .ok_or("cannot find freedom-dive-omni")?;
        let llama_root = variable("LLAMA_ROOT").map(PathBuf::from);
        let llama_server = setting("LLAMA_SERVER")
            .map(PathBuf::from)
            .or_else(|| server(&home(), llama_root.as_deref(), || which("llama-server")))
            .ok_or("cannot find llama-server")?;
        Ok(Self {
            omni_bin,
            llama_server,
            gap_s,
            chunk_ms,
            omni_model: model("OMNI_MODEL", "qwen3-omni", OMNI_FILES),
            omni_mmproj: model(
                "OMNI_MMPROJ",
                "qwen3-omni",
                &["mmproj-Qwen3-Omni-30B-A3B-Instruct-Q8_0.gguf"],
            ),
            grounder_model: model("GROUNDER_MODEL", "gui-owl-2b", &["GUI-Owl-1.5-2B-Instruct.Q4_K_M.gguf"]),
            grounder_mmproj: model(
                "GROUNDER_MMPROJ",
                "gui-owl-2b",
                &["GUI-Owl-1.5-2B-Instruct.mmproj-Q8_0.gguf"],
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn omni_prefers_installed_then_cached_and_iq3_within_each_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let discover = || model_path(root, "qwen3-omni", OMNI_FILES);
        let local = root.join(".local/share/freedom-dive/models/qwen3-omni");
        let cached = root.join(".cache/freefall-phase2-models/qwen3-omni");
        assert_eq!(discover(), local.join(OMNI_FILES[0]));
        for dir in [cached, local] {
            fs::create_dir_all(&dir).unwrap();
            for name in OMNI_FILES.iter().rev() {
                let path = dir.join(name);
                fs::write(&path, []).unwrap();
                assert_eq!(discover(), path);
            }
        }
    }

    #[test]
    fn executable_local_server_precedes_path_then_unsloth() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let path = || Some(PathBuf::from("/opt/bin/llama-server"));
        let custom_root = temp.path().join("custom-llama");
        let custom = custom_root.join("build/bin/llama-server");
        let legacy = home.join(".unsloth/llama.cpp/build/bin/llama-server");
        let local = home.join(".local/share/freedom-dive/llama.cpp/build/bin/llama-server");
        assert_eq!(server(home, None, || None), None);
        for bin in [&legacy, &local] {
            fs::create_dir_all(bin.parent().unwrap()).unwrap();
            fs::write(bin, []).unwrap();
            assert_eq!(server(home, None, path), path());
            fs::set_permissions(bin, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(server(home, None, || None), Some(bin.clone()));
        }
        assert_eq!(server(home, None, path), Some(local.clone()));
        fs::create_dir_all(custom.parent().unwrap()).unwrap();
        fs::write(&custom, []).unwrap();
        fs::set_permissions(&custom, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(server(home, Some(&custom_root), path), Some(custom));
    }
}
