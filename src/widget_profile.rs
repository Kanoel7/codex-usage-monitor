//! Which taskbar widget this process drives.
//!
//! One executable serves up to three independent widgets. The primary widget
//! (started normally) keeps the original settings, single-instance mutex and
//! startup entry, and shows Codex usage. Companion widgets are the same
//! executable started with `--widget=claude` or `--widget=antigravity`: each
//! has its own settings file, position, visibility and mutex, shows its own
//! provider, and is launched and closed by the primary widget. All behavior
//! lives in the shared code; only the values below differ between them.

use std::sync::OnceLock;

pub const CLAUDE_WIDGET_ARG: &str = "--widget=claude";
pub const ANTIGRAVITY_WIDGET_ARG: &str = "--widget=antigravity";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidgetProfile {
    Primary,
    Claude,
    Antigravity,
}

static PROFILE: OnceLock<WidgetProfile> = OnceLock::new();

pub fn init(args: &[String]) {
    let profile = if args.iter().any(|arg| arg == CLAUDE_WIDGET_ARG) {
        WidgetProfile::Claude
    } else if args.iter().any(|arg| arg == ANTIGRAVITY_WIDGET_ARG) {
        WidgetProfile::Antigravity
    } else {
        WidgetProfile::Primary
    };
    let _ = PROFILE.set(profile);
}

pub fn current() -> WidgetProfile {
    *PROFILE.get().unwrap_or(&WidgetProfile::Primary)
}

pub fn is_primary() -> bool {
    current() == WidgetProfile::Primary
}

impl WidgetProfile {
    pub const ALL: [WidgetProfile; 3] = [
        WidgetProfile::Primary,
        WidgetProfile::Claude,
        WidgetProfile::Antigravity,
    ];

    pub const COMPANIONS: [WidgetProfile; 2] =
        [WidgetProfile::Claude, WidgetProfile::Antigravity];

    pub fn others(self) -> impl Iterator<Item = WidgetProfile> {
        Self::ALL.into_iter().filter(move |&profile| profile != self)
    }

    pub fn launch_arg(self) -> Option<&'static str> {
        match self {
            WidgetProfile::Primary => None,
            WidgetProfile::Claude => Some(CLAUDE_WIDGET_ARG),
            WidgetProfile::Antigravity => Some(ANTIGRAVITY_WIDGET_ARG),
        }
    }

    /// Folder under %APPDATA% that holds this widget's settings.json.
    pub fn settings_dir(self) -> &'static str {
        match self {
            WidgetProfile::Primary => "CodexUsage",
            WidgetProfile::Claude => r"CodexUsage\claude-widget",
            WidgetProfile::Antigravity => r"CodexUsage\antigravity-widget",
        }
    }

    pub fn mutex_name(self) -> &'static str {
        match self {
            WidgetProfile::Primary => r"Global\CodexUsage",
            WidgetProfile::Claude => r"Global\CodexUsage.ClaudeWidget",
            WidgetProfile::Antigravity => r"Global\CodexUsage.AntigravityWidget",
        }
    }

    pub fn window_class(self) -> &'static str {
        match self {
            WidgetProfile::Primary => "CodexUsage",
            WidgetProfile::Claude => "CodexUsage.ClaudeWidget",
            WidgetProfile::Antigravity => "CodexUsage.AntigravityWidget",
        }
    }

    /// Monitored services for this widget: [claude, codex, antigravity].
    pub fn default_services(self) -> [bool; 3] {
        match self {
            WidgetProfile::Primary => [false, true, false],
            WidgetProfile::Claude => [true, false, false],
            WidgetProfile::Antigravity => [false, false, true],
        }
    }

    pub fn title(self) -> Option<&'static str> {
        match self {
            WidgetProfile::Primary => None,
            WidgetProfile::Claude => Some("Claude Usage"),
            WidgetProfile::Antigravity => Some("Antigravity Usage"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widgets_never_share_instance_identity_or_settings() {
        for (i, &a) in WidgetProfile::ALL.iter().enumerate() {
            for &b in &WidgetProfile::ALL[i + 1..] {
                assert_ne!(a.mutex_name(), b.mutex_name());
                assert_ne!(a.window_class(), b.window_class());
                assert_ne!(a.settings_dir(), b.settings_dir());
            }
        }
    }

    #[test]
    fn each_widget_monitors_only_its_own_provider() {
        assert_eq!(WidgetProfile::Primary.default_services(), [false, true, false]);
        assert_eq!(WidgetProfile::Claude.default_services(), [true, false, false]);
        assert_eq!(WidgetProfile::Antigravity.default_services(), [false, false, true]);
    }
}
