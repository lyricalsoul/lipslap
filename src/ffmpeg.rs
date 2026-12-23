//! The one place that starts ffmpeg.
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// Runs ffmpeg with `stdin` as its input pipe and returns what it wrote to its output pipe.
pub async fn run(args: &[&str], stdin: Vec<u8>, limit: Duration) -> anyhow::Result<Vec<u8>> {
    let mut child = tokio::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| anyhow::anyhow!("failed to spawn ffmpeg: {e}"))?;
    let mut pipe = child.stdin.take().expect("stdin is piped");
    // written while the output is read, or both sides could wait on a full pipe. ffmpeg may stop reading early.
    let write = async move {
        let _ = pipe.write_all(&stdin).await;
    };
    let (_, output) = tokio::time::timeout(limit, async { tokio::join!(write, child.wait_with_output()) })
        .await
        .map_err(|_| anyhow::anyhow!("ffmpeg timed out"))?;
    let output = output?;
    if !output.status.success() {
        anyhow::bail!("ffmpeg failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output.stdout)
}

/// A file for ffmpeg to read or write, deleted when dropped.
pub struct TempFile(PathBuf);

impl TempFile {
    pub async fn new(extension: &str, bytes: &[u8]) -> std::io::Result<Self> {
        let name = format!("lipslap-{}.{extension}", crate::generator::random_id());
        let file = Self(std::env::temp_dir().join(name));
        tokio::fs::write(&file.0, bytes).await?;
        Ok(file)
    }

    pub fn path(&self) -> &str {
        self.0.to_str().expect("the temporary folder is valid utf-8")
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
