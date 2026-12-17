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
pub fn panel() -> Result<PathBuf, String> {
    if let Some(dir) = variable("FREEDOM_DIVE_PANEL_DIR") {
        return Ok(PathBuf::from(dir).join("shell.qml"));
    }
    [
        home().join(".local/share/freedom-dive/panel/shell.qml"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../panel/shell.qml"),
        PathBuf::from("panel/shell.qml"),
    ]
    .into_iter()
    .find_map(|p| p.canonicalize().ok())
    .ok_or("cannot find panel/shell.qml".into())
}
fn model(name: &str, folder: &str, file: &str) -> PathBuf {
    if let Some(p) = setting(name) {
        return p.into();
    }
    let installed = home().join(".local/share/freedom-dive/models").join(folder).join(file);
    if installed.is_file() {
        installed
    } else {
        home().join(".cache/freefall-phase2-models").join(folder).join(file)
    }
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
        let llama_server = setting("LLAMA_SERVER")
            .map(PathBuf::from)
            .or_else(|| {
                let bin = home().join(".unsloth/llama.cpp/build/bin/llama-server");
                executable(&bin).then_some(bin)
            })
            .or_else(|| which("llama-server"))
            .ok_or("cannot find llama-server")?;
        Ok(Self {
            omni_bin,
            llama_server,
            gap_s,
            chunk_ms,
            omni_model: model("OMNI_MODEL", "qwen3-omni", "Qwen3-Omni-30B-A3B-Instruct-IQ3_M.gguf"),
            omni_mmproj: model(
                "OMNI_MMPROJ",
                "qwen3-omni",
                "mmproj-Qwen3-Omni-30B-A3B-Instruct-Q8_0.gguf",
            ),
            grounder_model: model("GROUNDER_MODEL", "gui-owl-2b", "GUI-Owl-1.5-2B-Instruct.Q4_K_M.gguf"),
            grounder_mmproj: model(
                "GROUNDER_MMPROJ",
                "gui-owl-2b",
                "GUI-Owl-1.5-2B-Instruct.mmproj-Q8_0.gguf",
            ),
        })
    }
}
