//! Oodle and LZ5 decoder bridge supporting all three Polar wire protocols:
//! 1. Android Unix abstract socket (`DM_OODLE_ANDROID_SOCKET` + `DM_OODLE_ANDROID_LOG`),
//!    including batched `oodle_file_job` (`0x4a4f4d444a4f4d44`).
//! 2. PC Linux `DM_OODLE_OOZ` (`dm/third_party/ooz/build.sh` `unoodle` worker).
//! 3. PC Linux `DM_LZ5_DECODER` (`dm/third_party/lizard/build.sh` worker) and `DM_OODLE_HOST`.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use polar_core::env::EnvOverlay;
use polar_core::{PolarError, Result};

const FILE_JOB_MAGIC: u64 = 0x4a4f_4d44_4a4f_4d44;

/// Detect LZ5 v2 blocks (matching `shader_split.py::_lz5_stream`).
pub fn is_lz5_stream(comp: &[u8]) -> bool {
    let Some(&first) = comp.first() else {
        return false;
    };
    (10..=49).contains(&first)
        && first != 0x0c
        && first != 0x2c
        && !comp.starts_with(b"\x28\xb5\x2f\xfd")
}

enum ErrSource {
    TempFile(File),
    LogPath(PathBuf),
}

impl ErrSource {
    fn read_tail(&mut self, max_bytes: usize) -> String {
        let raw = match self {
            Self::TempFile(f) => {
                let _ = f.seek(SeekFrom::Start(0));
                let mut buf = Vec::new();
                let _ = f.read_to_end(&mut buf);
                buf
            }
            Self::LogPath(p) => std::fs::read(p).unwrap_or_default(),
        };
        let s = String::from_utf8_lossy(&raw);
        if s.len() > max_bytes {
            s[s.len() - max_bytes..].to_owned()
        } else {
            s.into_owned()
        }
    }
}

enum Transport {
    Process {
        child: Child,
        stdin: BufWriter<ChildStdin>,
        stdout: BufReader<ChildStdout>,
        err: ErrSource,
        label: String,
    },
    Socket {
        writer: BufWriter<UnixStream>,
        reader: BufReader<UnixStream>,
        err: ErrSource,
        label: String,
    },
}

impl Transport {
    fn ask(&mut self, comp: &[u8], raw_len: usize) -> (Option<Vec<u8>>, bool) {
        let mut hdr = [0u8; 16];
        hdr[..8].copy_from_slice(&(comp.len() as u64).to_le_bytes());
        hdr[8..16].copy_from_slice(&(raw_len as u64).to_le_bytes());
        let mut resp = [0u8; 8];
        let ok = match self {
            Self::Process { stdin, stdout, .. } => stdin
                .write_all(&hdr)
                .and_then(|()| stdin.write_all(comp))
                .and_then(|()| stdin.flush())
                .and_then(|()| stdout.read_exact(&mut resp)),
            Self::Socket { writer, reader, .. } => writer
                .write_all(&hdr)
                .and_then(|()| writer.write_all(comp))
                .and_then(|()| writer.flush())
                .and_then(|()| reader.read_exact(&mut resp)),
        };
        if ok.is_err() {
            return (None, true);
        }
        let got = u64::from_le_bytes(resp);
        if got != raw_len as u64 {
            return (None, got != 0);
        }
        let mut out = vec![0u8; raw_len];
        let rd = match self {
            Self::Process { stdout, .. } => stdout.read_exact(&mut out),
            Self::Socket { reader, .. } => reader.read_exact(&mut out),
        };
        if rd.is_err() {
            return (None, true);
        }
        (Some(out), false)
    }

    fn err_tail(&mut self) -> String {
        match self {
            Self::Process { err, .. } | Self::Socket { err, .. } => err.read_tail(3000),
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Process { label, .. } | Self::Socket { label, .. } => label,
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        if let Self::Process { child, stdin, .. } = self {
            let _ = stdin.flush();
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn connect_abstract_unix(sock_name: &str) -> std::io::Result<UnixStream> {
    #[cfg(target_os = "android")]
    use std::os::android::net::SocketAddrExt;
    #[cfg(target_os = "linux")]
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::SocketAddr;
    let addr = SocketAddr::from_abstract_name(sock_name.as_bytes())?;
    UnixStream::connect_addr(&addr)
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn connect_abstract_unix(sock_name: &str) -> std::io::Result<UnixStream> {
    UnixStream::connect(sock_name)
}

fn connect_android_socket(sock_name: &str, log_path: &str) -> Result<Transport> {
    let mut stream = None;
    for _ in 0..200 {
        if let Ok(s) = connect_abstract_unix(sock_name) {
            stream = Some(s);
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let Some(s) = stream else {
        return Err(PolarError::InvalidInput(format!(
            "cannot connect to Android Oodle service socket {sock_name} (see the work folder's logs/oodle.log)"
        )));
    };
    let s2 = s
        .try_clone()
        .map_err(|e| PolarError::io("cloning Android Oodle socket", e))?;
    Ok(Transport::Socket {
        writer: BufWriter::new(s),
        reader: BufReader::new(s2),
        err: ErrSource::LogPath(PathBuf::from(log_path)),
        label: "the game's decoder in the Android OodleService".to_owned(),
    })
}

fn spawn_worker(argv: &[String], env: &EnvOverlay, label: &str) -> Result<Transport> {
    let err_file =
        tempfile::tempfile().map_err(|e| PolarError::io("creating decoder stderr tempfile", e))?;
    let err_dup = err_file
        .try_clone()
        .map_err(|e| PolarError::io("duplicating decoder stderr tempfile", e))?;
    let mut cmd = Command::new(&argv[0]);
    if argv.len() > 1 {
        cmd.args(&argv[1..]);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(err_dup));
    for (k, v) in env.iter() {
        cmd.env(k, v);
    }
    cmd.env("DM_OODLE_SERVE", "1");
    let mut child = cmd
        .spawn()
        .map_err(|e| PolarError::io(format!("spawning decoder {}", argv[0]), e))?;
    let stdin = child.stdin.take().ok_or_else(|| {
        PolarError::InvalidInput(format!("decoder {} missing stdin pipe", argv[0]))
    })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        PolarError::InvalidInput(format!("decoder {} missing stdout pipe", argv[0]))
    })?;
    Ok(Transport::Process {
        child,
        stdin: BufWriter::new(stdin),
        stdout: BufReader::new(stdout),
        err: ErrSource::TempFile(err_file),
        label: label.to_owned(),
    })
}

struct BridgeState {
    oodle: Option<Transport>,
    lz5: Option<Transport>,
}

/// Thread-safe lazy Oodle/LZ5 decoder bridge honoring `EnvOverlay`.
pub struct OodleBridge {
    env: EnvOverlay,
    state: Mutex<BridgeState>,
}

impl OodleBridge {
    pub fn new(env: EnvOverlay) -> Self {
        Self {
            env,
            state: Mutex::new(BridgeState {
                oodle: None,
                lz5: None,
            }),
        }
    }

    pub fn has_android_socket(&self) -> bool {
        self.env.get_non_empty("DM_OODLE_ANDROID_SOCKET").is_some()
    }

    pub fn has_ooz(&self) -> bool {
        self.env.get_non_empty("DM_OODLE_OOZ").is_some()
    }

    pub fn has_any_oodle(&self) -> bool {
        self.has_android_socket()
            || self.has_ooz()
            || (self.env.get_non_empty("DM_OODLE_HOST").is_some()
                && self.env.get_non_empty("DM_OODLE_MODULES").is_some())
    }

    fn ensure_oodle<'a>(&self, st: &'a mut BridgeState) -> Result<&'a mut Transport> {
        if st.oodle.is_none() {
            let transport = if let Some(sock) = self.env.get_non_empty("DM_OODLE_ANDROID_SOCKET") {
                let log = self
                    .env
                    .get("DM_OODLE_ANDROID_LOG")
                    .unwrap_or("")
                    .to_owned();
                connect_android_socket(sock, &log)?
            } else if let Some(ooz) = self.env.get_non_empty("DM_OODLE_OOZ") {
                spawn_worker(
                    &[ooz.to_owned()],
                    &self.env,
                    "the ooz worker (DM_OODLE_OOZ; not the game's own decoder)",
                )?
            } else if let (Some(host), Some(mods)) = (
                self.env.get_non_empty("DM_OODLE_HOST"),
                self.env.get_non_empty("DM_OODLE_MODULES"),
            ) {
                spawn_worker(
                    &[host.to_owned(), mods.to_owned()],
                    &self.env,
                    "the game's decoder in the Mac host",
                )?
            } else {
                return Err(PolarError::InvalidInput(
                    "Oodle- or LZ5-compressed game files: set DM_OODLE_HOST and DM_OODLE_MODULES, or DM_OODLE_OOZ (the ooz worker) and DM_LZ5_DECODER (the LZ5 worker)".to_owned(),
                ));
            };
            st.oodle = Some(transport);
        }
        st.oodle.as_mut().ok_or_else(|| {
            PolarError::InvalidInput("internal error: Oodle transport missing".to_owned())
        })
    }

    fn ensure_lz5<'a>(&self, st: &'a mut BridgeState) -> Result<&'a mut Transport> {
        if st.lz5.is_none() {
            let Some(exe) = self.env.get_non_empty("DM_LZ5_DECODER") else {
                return Err(PolarError::InvalidInput(
                    "LZ5-compressed game files: set DM_LZ5_DECODER (build dm/third_party/lizard/build.sh), or prepare on the device with the game's own decoder".to_owned(),
                ));
            };
            st.lz5 = Some(spawn_worker(
                &[exe.to_owned()],
                &self.env,
                "the LZ5 decoder (DM_LZ5_DECODER)",
            )?);
        }
        st.lz5.as_mut().ok_or_else(|| {
            PolarError::InvalidInput("internal error: LZ5 transport missing".to_owned())
        })
    }

    /// Decode a stream; returns `(Some(bytes), false)` on success, `(None, gone)` on refusal/crash.
    pub fn ask(
        &self,
        comp: &[u8],
        raw_len: usize,
    ) -> Result<(Option<Vec<u8>>, bool, String, String)> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| PolarError::InvalidInput("OodleBridge lock poisoned".to_owned()))?;
        let tr = if is_lz5_stream(comp) && !self.has_android_socket() {
            self.ensure_lz5(&mut st)?
        } else {
            self.ensure_oodle(&mut st)?
        };
        let (res, gone) = tr.ask(comp, raw_len);
        if res.is_some() {
            Ok((res, false, String::new(), String::new()))
        } else {
            let lbl = tr.label().to_owned();
            let said = tr.err_tail();
            Ok((None, gone, lbl, said))
        }
    }

    /// Decode a stream, failing with a descriptive `[RED]` error if decoding fails.
    pub fn decode(&self, comp: &[u8], raw_len: usize) -> Result<Vec<u8>> {
        let (res, _gone, lbl, said) = self.ask(comp, raw_len)?;
        match res {
            Some(v) => Ok(v),
            None => Err(PolarError::InvalidInput(format!(
                "{lbl} failed on a {} → {raw_len} byte stream; ---- host output ----\n{said}",
                comp.len()
            ))),
        }
    }

    /// Blind-scan speculative decode (matching `shader_split.py::oodle_supposed`).
    pub fn decode_supposed(&self, comp: &[u8], raw_len: usize) -> Result<Option<Vec<u8>>> {
        let (res, gone, lbl, said) = self.ask(comp, raw_len)?;
        if let Some(v) = res {
            return Ok(Some(v));
        }
        if gone && !said.contains("no streaming decoder to find") {
            return Err(PolarError::InvalidInput(format!(
                "{lbl} failed on a {} → {raw_len} byte stream; ---- host output ----\n{said}",
                comp.len()
            )));
        }
        Ok(None)
    }

    /// Run a batched `DMOJ` `oodle.job -> oodle.job.out` directly inside Android `OodleService`.
    /// Returns `Ok(true)` if handled by the socket, `Ok(false)` to fall back to per-record decoding.
    pub fn decode_file_job(&self, job_path: &str) -> Result<bool> {
        if !self.has_android_socket() {
            return Ok(false);
        }
        let pb = job_path.as_bytes();
        if pb.is_empty() || pb.len() >= 1024 {
            return Ok(false);
        }
        let mut st = self
            .state
            .lock()
            .map_err(|_| PolarError::InvalidInput("OodleBridge lock poisoned".to_owned()))?;
        let tr = self.ensure_oodle(&mut st)?;
        let Transport::Socket { writer, reader, .. } = tr else {
            return Ok(false);
        };
        let mut hdr = [0u8; 16];
        hdr[..8].copy_from_slice(&FILE_JOB_MAGIC.to_le_bytes());
        hdr[8..16].copy_from_slice(&(pb.len() as u64).to_le_bytes());
        let mut resp = [0u8; 8];
        let ok = writer
            .write_all(&hdr)
            .and_then(|()| writer.write_all(pb))
            .and_then(|()| writer.flush())
            .and_then(|()| reader.read_exact(&mut resp));
        if ok.is_err() {
            return Ok(false);
        }
        Ok(u64::from_le_bytes(resp) == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz5_stream_detection_matches_python() {
        assert!(is_lz5_stream(&[0x2d, 0x00]));
        assert!(!is_lz5_stream(&[0x0c, 0x00]));
        assert!(!is_lz5_stream(&[0x2c, 0x00]));
        assert!(!is_lz5_stream(b"\x28\xb5\x2f\xfd\x00"));
        assert!(!is_lz5_stream(&[0x8c, 0x0a]));
        assert!(!is_lz5_stream(&[]));
    }
}
