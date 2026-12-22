//! `sshure agent` in front of a real `ssh-agent` with a throwaway key, for
//! the agent tests (`tests/agent.rs`, `tests/claude_code.rs`).

use std::ffi::OsString;
use std::io::{BufRead, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};

use sshure::socket_dir::SocketDir;

use super::{Wrapped, runtime_dir, runtime_dir_path, wait_for_exit};

pub const COMMENT: &str = "demo@laptop";

/// Signs each file given as an argument in turn, printing its exit status.
pub const SIGN_SCRIPT: &str = r#"for file in "$@"; do
  ssh-keygen -Y sign -U -f key.pub -n file "$file"
  echo "$file: $?"
done
"#;

/// `SSH2_AGENTC_SIGN_REQUEST` for the key `key_blob` over `data`, with no
/// flags (OpenSSH 10.6p2 `PROTOCOL.agent`).
pub fn sign_request(key_blob: &[u8], data: &[u8]) -> Vec<u8> {
    [
        &[sshure::agent_protocol::SSH2_AGENTC_SIGN_REQUEST][..],
        &sshure::agent_protocol::ssh_string(key_blob),
        &sshure::agent_protocol::ssh_string(data),
        &[0; 4],
    ]
    .concat()
}

/// How `child` exited, waiting up to `DEADLINE` for it.
pub fn wait_with_deadline(child: &mut Child, what: &str) -> ExitStatus {
    wait_for_exit(what, || child.try_wait().unwrap(), String::new)
}

pub fn run(command: &mut Command, what: &str) -> String {
    let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
    let status = wait_with_deadline(&mut child, what);
    let mut output = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut output)
        .unwrap();
    assert!(status.success(), "{what} failed ({status}): {output}");
    output
}

/// A temporary directory holding a runtime directory, `runtime`, and a
/// throwaway key, `key`.
pub fn dir_with_key() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    runtime_dir(dir.path());
    run(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", COMMENT, "-f"])
            .arg(dir.path().join("key")),
        "ssh-keygen making the key",
    );
    dir
}

/// Runs `ssh-add <args>` in `dir` against the agent at `socket`.
pub fn ssh_add(dir: &Path, socket: &Path, args: &[&str]) -> String {
    run(
        Command::new("ssh-add")
            .args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", dir)
            .env("SSH_AUTH_SOCK", socket)
            .stderr(Stdio::null()),
        &format!("ssh-add {}", args.join(" ")),
    )
}

/// The backend `ssh-agent`'s socket, in the test's directory.
const BACKEND_SOCKET: &str = "backend.sock";

/// A real `ssh-agent` holding a throwaway key, and `sshure agent` in front
/// of it, all in one temporary directory.
pub struct Agents {
    pub dir: tempfile::TempDir,
    pub ssh_agent: Child,
    pub sshure: Child,
}

impl Agents {
    /// Starts both agents. `ssh_agent_env` and `sshure_env` are added to
    /// otherwise empty environments.
    pub fn start(ssh_agent_env: &[(&str, &Path)], sshure_env: &[(&str, &Path)]) -> Self {
        let dir = dir_with_key();
        std::fs::write(dir.path().join("sign.sh"), SIGN_SCRIPT).unwrap();

        let backend = dir.path().join(BACKEND_SOCKET);
        let mut ssh_agent = Command::new("ssh-agent")
            .arg("-D")
            .arg("-a")
            .arg(&backend)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .envs(ssh_agent_env.iter().copied())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // ssh-agent -D prints its SSH_AUTH_SOCK line once it listens
        // (OpenSSH 10.6p2 `ssh-agent.c`, lines 2493-2537).
        assert!(read_line(&mut ssh_agent).starts_with("SSH_AUTH_SOCK="));

        let mut sshure = start_sshure(
            dir.path(),
            &["--backend-socket".as_ref(), backend.as_os_str()],
            sshure_env,
        );
        let announced = read_line(&mut sshure);
        let agents = Self {
            dir,
            ssh_agent,
            sshure,
        };
        assert_eq!(
            announced,
            format!(
                "SSH_AUTH_SOCK='{}'; export SSH_AUTH_SOCK;\n",
                agents.agent_socket().display()
            ),
            "{}",
            agents.log()
        );
        agents
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn runtime_dir(&self) -> PathBuf {
        runtime_dir_path(self.dir.path())
    }

    /// The backend `ssh-agent`'s socket.
    pub fn backend_socket(&self) -> PathBuf {
        self.path(BACKEND_SOCKET)
    }

    /// The agent's own socket, used outside wrapped terminals.
    pub fn agent_socket(&self) -> PathBuf {
        SocketDir::in_runtime_dir(&self.runtime_dir()).agent()
    }

    /// What `sshure agent` wrote to its standard error.
    pub fn log(&self) -> String {
        log(self.dir.path())
    }

    /// Runs `ssh-add <args>` in the directory against the agent at `socket`.
    pub fn ssh_add(&self, socket: &Path, args: &[&str]) -> String {
        ssh_add(self.dir.path(), socket, args)
    }

    /// Adds the key straight to `ssh-agent`, without constraints.
    pub fn add_key_to_backend(&self) {
        self.ssh_add(&self.backend_socket(), &["key"]);
    }

    /// The key's fingerprint as `ssh-keygen -l` prints it.
    pub fn fingerprint(&self) -> String {
        self.fingerprint_of("key.pub")
    }

    /// The fingerprint of the public key in `file`, as `ssh-keygen -l`
    /// prints it.
    pub fn fingerprint_of(&self, file: &str) -> String {
        let listed = run(
            Command::new("ssh-keygen")
                .arg("-l")
                .arg("-f")
                .arg(self.path(file)),
            "ssh-keygen -l",
        );
        listed.split_whitespace().nth(1).unwrap().to_owned()
    }

    /// The public key in `file` (as `ssh-keygen` writes it), as the agent
    /// protocol carries it.
    pub fn public_key_blob(&self, file: &str) -> Vec<u8> {
        ssh_key::PublicKey::from_openssh(&std::fs::read_to_string(self.path(file)).unwrap())
            .unwrap()
            .to_bytes()
            .unwrap()
    }

    /// `ssh-keygen -Y sign` for `file` (created here), through the agent's
    /// own socket, run by this test process.
    pub fn sign(&self, file: &str) -> Command {
        self.sign_through(file, &self.agent_socket())
    }

    /// As [`Self::sign`], through the agent socket `socket`.
    pub fn sign_through(&self, file: &str, socket: &Path) -> Command {
        std::fs::write(self.path(file), "made-up data\n").unwrap();
        let mut command = Command::new("ssh-keygen");
        command
            .args(["-Y", "sign", "-U", "-f", "key.pub", "-n", "file", file])
            .current_dir(self.dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("SSH_AUTH_SOCK", socket)
            .stderr(Stdio::null());
        command
    }

    pub fn sign_and_wait(&self, file: &str) -> ExitStatus {
        let mut child = self.sign(file).spawn().unwrap();
        wait_with_deadline(&mut child, "ssh-keygen -Y sign")
    }

    /// Whether `file` has a signature that verifies with the key.
    pub fn signed(&self, file: &str) -> bool {
        let signature = self.path(&format!("{file}.sig"));
        if !signature.exists() {
            return false;
        }
        let public_key = std::fs::read_to_string(self.path("key.pub")).unwrap();
        std::fs::write(
            self.path("allowed_signers"),
            format!("{COMMENT} {public_key}"),
        )
        .unwrap();
        let status = Command::new("ssh-keygen")
            .args(["-Y", "verify", "-f", "allowed_signers", "-I", COMMENT])
            .args(["-n", "file", "-s"])
            .arg(&signature)
            .current_dir(self.dir.path())
            .stdin(std::fs::File::open(self.path(file)).unwrap())
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "the signature of {file} does not verify");
        true
    }

    /// Runs `sshure wrap -- sh -c <script>` in a 24x80 test pty; it
    /// registers with the agent and gives the script its terminal's socket.
    pub fn wrap(&self, script: &str) -> Wrapped {
        self.wrap_with_env(script, &[])
    }

    /// As [`Self::wrap`], with `env` added to the wrapper's environment.
    pub fn wrap_with_env(&self, script: &str, env: &[(&str, OsString)]) -> Wrapped {
        Wrapped::start(
            self.dir.path(),
            &self.runtime_dir(),
            &["sh", "-c", script],
            env,
        )
    }
}

impl Drop for Agents {
    fn drop(&mut self) {
        let _ = self.sshure.kill();
        let _ = self.ssh_agent.kill();
        let _ = self.sshure.wait();
        let _ = self.ssh_agent.wait();
    }
}

/// Where `start_sshure` puts the agent's standard error in `dir`.
fn log_path(dir: &Path) -> PathBuf {
    dir.join("sshure.log")
}

/// What the agent `start_sshure` started in `dir` wrote to its standard
/// error.
pub fn log(dir: &Path) -> String {
    std::fs::read_to_string(log_path(dir)).unwrap()
}

/// Starts `sshure agent <args>` in `dir`, with its runtime directory there,
/// `env` added to an otherwise empty environment, its standard error in
/// `sshure.log` and its standard output piped.
pub fn start_sshure(dir: &Path, args: &[&std::ffi::OsStr], env: &[(&str, &Path)]) -> Child {
    let log = std::fs::File::create(log_path(dir)).unwrap();
    Command::new(env!("CARGO_BIN_EXE_sshure"))
        .arg("agent")
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("XDG_RUNTIME_DIR", runtime_dir_path(dir))
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .stderr(log)
        .spawn()
        .unwrap()
}

/// The next line `child` prints: for `sshure agent`, the line that says it
/// listens, printed once it does; empty if it ended first.
pub fn read_line(child: &mut Child) -> String {
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    line
}

/// Ends a wrapped script that waits for a line after its work.
pub fn finish(mut wrapped: Wrapped) {
    wrapped.wait_for_screen("the script to finish", |s| {
        s.contents().contains("finished")
    });
    wrapped.type_keys(b"\r");
    wrapped.wait_for_exit();
}

/// Writes an askpass script into `dir` that records its message and the
/// `SSH_ASKPASS_PROMPT` hint next to itself and exits with the status in
/// `askpass.answer`.
pub fn write_askpass(dir: &Path) -> PathBuf {
    let script = dir.join("askpass");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         printf '%s' \"$SSH_ASKPASS_PROMPT\" > \"$0.hint\"\n\
         printf '%s' \"$1\" > \"$0.message\"\n\
         exit \"$(cat \"$0.answer\")\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}
