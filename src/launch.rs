//! Browser process launching. Commands remain argument vectors end to end.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use crate::browsers::BrowserProfile;

/// Whether the launched browser may take focus.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    /// Pass this xdg-activation token, so the compositor focuses the browser.
    Take(String),
    /// Pass no token, so the browser opens without taking focus.
    #[default]
    Leave,
}

impl Focus {
    /// Passes on the token Flipper was started with, if any, as when a rule
    /// opens the link without showing the picker.
    pub fn inherited() -> Self {
        std::env::var("XDG_ACTIVATION_TOKEN")
            .ok()
            .filter(|token| !token.is_empty())
            .map_or(Self::Leave, Self::Take)
    }
}

pub fn launch(profile: &BrowserProfile, url: &str, focus: Focus) -> std::io::Result<()> {
    let handoff;
    let url = match profile.container {
        Some(container) => {
            handoff = container_url(container, url);
            handoff.as_str()
        }
        None => url,
    };
    let mut argv = profile.launch.clone();
    let mut replaced = false;
    for argument in &mut argv {
        if argument == "{url}" {
            *argument = url.to_owned();
            replaced = true;
        }
    }
    if !replaced {
        argv.push(url.to_owned());
    }
    spawn(&argv, focus)
}

/// The Flipper Firefox add-on handles `ext+flipper:` and opens the URL in the
/// container; Firefox has no command-line option for containers.
fn container_url(container: u32, url: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("container", &container.to_string())
        .append_pair("url", url)
        .finish();
    format!("ext+flipper:{query}")
}

pub fn launch_argv(argv: &[String]) -> std::io::Result<()> {
    spawn(argv, Focus::Leave)
}

fn spawn(argv: &[String], focus: Focus) -> std::io::Result<()> {
    let Some((program, args)) = argv.split_first() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "browser command is empty",
        ));
    };

    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Never hand on a token Flipper itself was started with.
    command
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID");
    if let Focus::Take(token) = focus {
        command.env("XDG_ACTIVATION_TOKEN", token);
    }

    // SAFETY: setsid is async-signal-safe and touches no Rust state.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    let mut child = command.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
