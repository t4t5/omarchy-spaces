//! `sessions/rex/install.sh`: installs `space-rex` from the release of the
//! plugin's version, follows the plugin's updates, and is undone on removal.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn manifest(version: &str) -> String {
    format!("{{\n  \"version\": \"{version}\",\n  \"id\": \"com.t4t5.spaces\"\n}}\n")
}

fn executable(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Env {
    tmp: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        let env = Env {
            tmp: tempfile::tempdir().unwrap(),
        };
        let root = repo();
        for file in [
            "install.sh",
            "uninstall.sh",
            "sessions/rex/install.sh",
            "sessions/rex/systemd/space-rex.service",
        ] {
            let to = env.plugin().join(file);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(root.join(file), to).unwrap();
        }
        env.set_version("0.0.1");
        // What the scripts call, noting what they were asked for.
        let note = format!("echo \"${{0##*/}} $*\" >>'{}'", env.log().display());
        executable(
            &env.stubs().join("systemctl"),
            &format!("#!/bin/bash\n{note}\n"),
        );
        executable(
            &env.stubs().join("hyprctl"),
            &format!("#!/bin/bash\n{note}\necho '[]'\n"),
        );
        executable(
            &env.stubs().join("omarchy-shell"),
            "#!/bin/bash\necho '{}'\n",
        );
        executable(
            &env.stubs().join("omarchy"),
            &format!("#!/bin/bash\n{note}\n"),
        );
        env
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }
    fn plugin(&self) -> PathBuf {
        self.path("home/.config/omarchy/plugins/com.t4t5.spaces")
    }
    fn stubs(&self) -> PathBuf {
        self.path("stubs")
    }
    fn log(&self) -> PathBuf {
        self.path("log")
    }
    fn installed(&self) -> PathBuf {
        self.path("home/.local/bin/space-rex")
    }
    fn unit(&self) -> PathBuf {
        self.path("home/.config/systemd/user/space-rex.service")
    }
    fn state(&self) -> PathBuf {
        self.path("home/.local/state/omarchy-spaces")
    }

    fn set_version(&self, version: &str) {
        fs::write(self.plugin().join("manifest.json"), manifest(version)).unwrap();
    }

    /// Publishes `binary` as the `space-rex` of `version`'s release.
    fn release(&self, version: &str, binary: &Path) {
        let stage = self.path(&format!("stage-{version}"));
        fs::create_dir_all(stage.join("scripts")).unwrap();
        fs::copy(
            repo().join("scripts/package.sh"),
            stage.join("scripts/package.sh"),
        )
        .unwrap();
        fs::copy(repo().join("LICENSE"), stage.join("LICENSE")).unwrap();
        fs::write(stage.join("manifest.json"), manifest(version)).unwrap();
        let out = Command::new("bash")
            .arg(stage.join("scripts/package.sh"))
            .arg(binary)
            .arg(std::env::consts::ARCH)
            .arg(self.path(&format!("releases/v{version}")))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    /// Runs one of the plugin's scripts, returning what it printed and called.
    fn run(&self, script: &Path, args: &[&str]) -> (Output, String) {
        fs::write(self.log(), "").unwrap();
        let out = Command::new("bash")
            .arg(script)
            .args(args)
            .env("HOME", self.path("home"))
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            // Away from any Rex server running here, which `space-rex ls` would reach.
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("SPACES_TRIES", "1")
            .env("PATH", format!("{}:/usr/bin:/bin", self.stubs().display()))
            .env(
                "SPACES_RELEASES",
                format!("file://{}", self.path("releases").display()),
            )
            .output()
            .unwrap();
        (out, fs::read_to_string(self.log()).unwrap())
    }

    fn rex(&self, args: &[&str]) -> (Output, String) {
        self.run(&self.plugin().join("sessions/rex/install.sh"), args)
    }
}

#[test]
fn installs_space_rex_only_when_asked_and_follows_the_plugin() {
    let env = Env::new();
    let fake = env.path("old/space-rex");
    executable(&fake, "#!/bin/sh\necho 'space-rex 0.0.1'\n");

    // Nothing was installed, so an update does nothing.
    let (out, did) = env.rex(&["--update"]);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout(&out).is_empty(), "{out:?}");
    assert_eq!(did, "");
    assert!(!env.installed().exists());

    // Not released yet.
    let (out, _) = env.rex(&[]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("is version 0.0.1 released"));

    // Installs the release's binary and starts its service.
    env.release("0.0.1", &fake);
    let (out, did) = env.rex(&[]);
    assert!(out.status.success(), "{out:?}");
    let said = stdout(&out);
    assert!(said.contains("Installed space-rex 0.0.1"), "{said}");
    assert!(
        said.contains("command = [\"space-rex\", \"shell\"]"),
        "{said}"
    );
    assert_eq!(fs::read(env.installed()).unwrap(), fs::read(&fake).unwrap());
    assert!(
        fs::read_to_string(env.unit())
            .unwrap()
            .contains("ExecStart=%h/.local/bin/space-rex daemon")
    );
    assert!(
        did.contains("systemctl --user enable --quiet space-rex.service"),
        "{did}"
    );
    assert!(
        did.contains("systemctl --user restart space-rex.service"),
        "{did}"
    );

    // The same version: nothing to do.
    let (out, did) = env.rex(&["--update"]);
    assert!(out.status.success() && stdout(&out).is_empty(), "{out:?}");
    assert_eq!(did, "");

    // The plugin updates: its setup, as the shell starts, brings space-rex along,
    // restarting the daemon only if it runs.
    executable(
        &env.path("home/.local/bin/space"),
        "#!/bin/sh\n# omarchy-spaces\n",
    );
    let real = Path::new(env!("CARGO_BIN_EXE_space-rex"));
    env.release("0.0.2", real);
    env.set_version("0.0.2");
    let (out, did) = env.run(&env.plugin().join("install.sh"), &["--setup"]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout(&out).contains("Installed space-rex 0.0.2"),
        "{out:?}"
    );
    assert_eq!(fs::read(env.installed()).unwrap(), fs::read(real).unwrap());
    assert!(
        did.contains("systemctl --user try-restart space-rex.service"),
        "{did}"
    );
    assert!(!did.contains("enable"), "{did}");

    // `--uninstall` stops and removes what it installed.
    let (out, did) = env.rex(&["--uninstall"]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        did.contains("systemctl --user disable --now space-rex.service"),
        "{did}"
    );
    assert!(!env.installed().exists());
    assert!(!env.unit().exists());
    assert!(!env.state().join("space-rex").exists());

    // A build of your own in its place is left alone by updates and uninstall.
    assert!(env.rex(&[]).0.status.success());
    executable(&env.installed(), "#!/bin/sh\necho 'space-rex custom'\n");
    env.set_version("0.0.1");
    let (out, did) = env.rex(&["--update"]);
    assert!(out.status.success() && stdout(&out).is_empty(), "{out:?}");
    assert_eq!(did, "");
    let (out, _) = env.rex(&["--uninstall"]);
    assert!(stdout(&out).contains("Left"), "{out:?}");
    assert!(
        fs::read_to_string(env.installed())
            .unwrap()
            .contains("custom")
    );

    // Nor does it replace another program of that name.
    executable(&env.installed(), "#!/bin/sh\necho 'something else'\n");
    let (out, _) = env.rex(&[]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("is another program"));
}

#[test]
fn removing_the_plugin_removes_the_space_rex_it_installed() {
    let env = Env::new();
    env.release("0.0.1", Path::new(env!("CARGO_BIN_EXE_space-rex")));
    assert!(env.rex(&[]).0.status.success());
    assert!(env.installed().exists());

    // As the plugin's service runs it once the folder is gone.
    let uninstall = env.state().join("uninstall.sh");
    fs::copy(env.plugin().join("uninstall.sh"), &uninstall).unwrap();
    fs::remove_dir_all(env.plugin()).unwrap();
    let (out, did) = env.run(&uninstall, &[]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        did.contains("systemctl --user disable --now space-rex.service"),
        "{did}"
    );
    assert!(!env.installed().exists());
    assert!(!env.unit().exists());
    assert!(!env.state().exists());
}
