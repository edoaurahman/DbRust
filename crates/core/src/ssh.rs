//! SSH tunnel through the system `ssh` client: keys, agent, ~/.ssh/config and known_hosts just work.

use std::process::Stdio;
use std::time::Duration;

use tokio::process::{Child, Command};

use crate::{Error, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Ssh {
    /// Empty = no tunnel. May be a ~/.ssh/config alias.
    pub host: String,
    /// 0 = ssh default / config.
    pub port: u16,
    /// Empty = ssh default / config.
    pub user: String,
    /// Private key file; empty = agent / default keys.
    pub key: String,
}

/// Running `ssh -L`; the process is killed when this is dropped.
pub struct Tunnel {
    _child: Child,
    pub local_port: u16,
}

impl Ssh {
    pub fn enabled(&self) -> bool {
        !self.host.trim().is_empty()
    }

    /// `ssh` arguments forwarding `local_port` to `target:port` as seen from the SSH host.
    fn args(&self, local_port: u16, target: &str, port: u16) -> Vec<String> {
        let mut a: Vec<String> = [
            "-N",
            "-o", "ExitOnForwardFailure=yes",
            // Never prompt (no terminal): fail fast instead of hanging on a password or unknown host key.
            "-o", "BatchMode=yes",
            // Trust a host on first use (no prompt possible); a changed host key is still refused.
            "-o", "StrictHostKeyChecking=accept-new",
            "-o", "ConnectTimeout=8",
            "-o", "ServerAliveInterval=30",
        ]
        .map(String::from)
        .into();
        a.push("-L".into());
        a.push(format!("127.0.0.1:{local_port}:{target}:{port}"));
        if self.port != 0 {
            a.extend(["-p".into(), self.port.to_string()]);
        }
        if !self.key.trim().is_empty() {
            let key = self.key.trim();
            // No shell here to expand "~".
            let key = match (key.strip_prefix("~/"), std::env::home_dir()) {
                (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
                _ => key.to_string(),
            };
            a.extend(["-i".into(), key]);
        }
        if !self.user.trim().is_empty() {
            a.extend(["-l".into(), self.user.trim().into()]);
        }
        // "--" so a host starting with '-' can't be read as an option.
        a.extend(["--".into(), self.host.trim().into()]);
        a
    }

    pub async fn open(&self, target: &str, port: u16) -> Result<Tunnel> {
        let local_port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let mut child = Command::new("ssh");
        child
            .args(self.args(local_port, target, port))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        child.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash
        let mut child = child
            .spawn()
            .map_err(|e| Error::Other(format!("SSH: cannot run ssh ({e})")))?;
        // Ready once the local port accepts connections; ssh exiting first means it failed.
        for _ in 0..100 {
            if let Some(status) = child.try_wait()? {
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    use tokio::io::AsyncReadExt;
                    e.read_to_string(&mut err).await.ok();
                }
                return Err(Error::Other(format!("SSH tunnel failed ({status}): {}", err.trim())));
            }
            if tokio::net::TcpStream::connect(("127.0.0.1", local_port)).await.is_ok() {
                return Ok(Tunnel { _child: child, local_port });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(Error::Other("SSH tunnel: timed out".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_args() {
        let s = Ssh { host: "bastion".into(), port: 2222, user: "me".into(), key: "/k".into() };
        let a = s.args(5000, "db.internal", 5432).join(" ");
        assert!(a.contains("-L 127.0.0.1:5000:db.internal:5432"), "{a}");
        assert!(a.ends_with("-p 2222 -i /k -l me -- bastion"), "{a}");
        assert!(!Ssh::default().enabled());
        let home = std::env::home_dir().unwrap().join(".ssh/k");
        let k = Ssh { host: "h".into(), key: "~/.ssh/k".into(), ..Default::default() }.args(1, "h", 2).join(" ");
        assert!(k.contains(&format!("-i {}", home.display())), "{k}");
        let bare = Ssh { host: "alias".into(), ..Default::default() }.args(1, "h", 2).join(" ");
        assert!(bare.ends_with("-L 127.0.0.1:1:h:2 -- alias"), "{bare}");
    }
}
