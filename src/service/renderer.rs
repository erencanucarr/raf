use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::process::Command;

pub const ENVIRONMENT_VARIABLE: &str = "GSK_RENDERER";
pub const NAMES: &[&str] = &["cairo", "gl", "vulkan", "auto"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    Cairo,
    Gl,
    Vulkan,
    Auto,
}

impl Renderer {
    pub fn from_name(name: &str) -> Self {
        match name {
            "gl" => Self::Gl,
            "vulkan" => Self::Vulkan,
            "auto" => Self::Auto,
            _ => Self::Cairo,
        }
    }

    fn gsk_name(self) -> Option<&'static str> {
        match self {
            Self::Cairo => Some("cairo"),
            Self::Gl => Some("gl"),
            Self::Vulkan => Some("vulkan"),
            Self::Auto => None,
        }
    }
}

pub fn value_to_export(configured: Renderer, inherited: Option<&OsStr>) -> Option<&'static str> {
    match inherited {
        Some(value) if !value.is_empty() => None,
        _ => configured.gsk_name(),
    }
}

const DISABLE: &str = "GDK_WAYLAND_DISABLE";
const PROTOCOL: &str = "ext_background_effect_manager_v1";
const MARKER: &str = "RAF_SET_BACKGROUND_EFFECT";

fn reserve(value: &str) -> Option<String> {
    if value
        .split([':', ';', ',', ' ', '\t'])
        .any(|s| s == PROTOCOL)
    {
        return None;
    }
    Some(if value.is_empty() {
        PROTOCOL.to_owned()
    } else {
        format!("{value}:{PROTOCOL}")
    })
}

pub fn owns_blur() -> bool {
    std::env::var_os(MARKER).is_some()
        && std::env::var(DISABLE).is_ok_and(|value| reserve(&value).is_none())
}

fn original_disable() -> Option<Option<String>> {
    if !owns_blur() {
        return None;
    }
    let value = std::env::var(DISABLE).unwrap_or_default();
    if value == PROTOCOL {
        return Some(None);
    }
    value
        .strip_suffix(&format!(":{PROTOCOL}"))
        .map(|original| Some(original.to_owned()))
}

pub fn restore_launch_environment(context: &gtk::gdk::AppLaunchContext) {
    use gtk::prelude::*;
    let Some(original) = original_disable() else {
        return;
    };
    context.unsetenv(MARKER);
    match original {
        Some(value) => context.setenv(DISABLE, value),
        None => context.unsetenv(DISABLE),
    }
}

pub fn restore_child_environment(command: &mut Command) {
    let Some(original) = original_disable() else {
        return;
    };
    command.env_remove(MARKER);
    match original {
        Some(value) => command.env(DISABLE, value),
        None => command.env_remove(DISABLE),
    };
}

pub fn restart_with(configured: Renderer) {
    let inherited = std::env::var_os(ENVIRONMENT_VARIABLE);
    let name = value_to_export(configured, inherited.as_deref());
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("WAYLAND_SOCKET").is_some();
    let disabled = std::env::var_os(DISABLE).unwrap_or_default();
    let protocols = disabled.to_str().filter(|_| wayland).and_then(reserve);
    if name.is_none() && protocols.is_none() {
        return;
    }
    let Ok(program) = std::env::current_exe() else {
        crate::diagnostics::log::warn(
            "renderer",
            "cannot find the raf program; GTK chooses the renderer",
            &[],
        );
        return;
    };
    let mut arguments = std::env::args_os();
    let invoked_as = arguments.next().unwrap_or_else(|| OsString::from("raf"));
    let mut command = Command::new(program);
    command.arg0(invoked_as).args(arguments);
    if let Some(name) = name {
        command
            .env(ENVIRONMENT_VARIABLE, name)
            .env(super::restart::RENDERER_MARKER, "1");
    }
    if let Some(protocols) = protocols {
        command.env(DISABLE, protocols).env(MARKER, "1");
    }
    let failure = command.exec();
    crate::diagnostics::log::warn(
        "renderer",
        "cannot restart with the configured renderer; GTK chooses the renderer",
        &[("reason", &failure)],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_only_once_and_preserve_existing_disables() {
        assert_eq!(reserve(""), Some(PROTOCOL.into()));
        let extended = reserve("foo,bar").unwrap();
        assert_eq!(extended, format!("foo,bar:{PROTOCOL}"));
        assert_eq!(reserve(&extended), None);
        assert_eq!(reserve(&format!("foo;{PROTOCOL} bar")), None);
    }

    #[test]
    fn every_name_maps_to_its_renderer() {
        let parsed: Vec<Renderer> = NAMES.iter().map(|name| Renderer::from_name(name)).collect();
        assert_eq!(
            parsed,
            [
                Renderer::Cairo,
                Renderer::Gl,
                Renderer::Vulkan,
                Renderer::Auto
            ]
        );
    }

    #[test]
    fn the_setting_is_exported_when_the_environment_is_silent() {
        assert_eq!(value_to_export(Renderer::Cairo, None), Some("cairo"));
        assert_eq!(value_to_export(Renderer::Gl, None), Some("gl"));
        assert_eq!(
            value_to_export(Renderer::Vulkan, Some(OsStr::new(""))),
            Some("vulkan")
        );
    }

    #[test]
    fn auto_leaves_the_choice_to_gtk() {
        assert_eq!(value_to_export(Renderer::Auto, None), None);
    }

    #[test]
    fn an_inherited_value_wins_over_the_setting() {
        assert_eq!(
            value_to_export(Renderer::Cairo, Some(OsStr::new("gl"))),
            None
        );
        assert_eq!(
            value_to_export(Renderer::Gl, Some(OsStr::new("cairo"))),
            None
        );
    }

    #[test]
    fn programs_raf_starts_get_back_the_users_own_setting() {
        let Some(_) = crate::testing::isolated(
            module_path!(),
            "programs_raf_starts_get_back_the_users_own_setting",
            |_, command| {
                command
                    .env(MARKER, "1")
                    .env(DISABLE, format!("theirs:{PROTOCOL}"));
            },
        ) else {
            return;
        };
        assert!(owns_blur());
        let mut command = Command::new("true");
        restore_child_environment(&mut command);
        let set: Vec<_> = command.get_envs().collect();
        assert!(set.contains(&(OsStr::new(MARKER), None)));
        assert!(set.contains(&(OsStr::new(DISABLE), Some(OsStr::new("theirs")))));
    }
}
