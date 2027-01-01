//! What a check for a newer release found and what an upgrade did, in the core's
//! words. The TUI's dialog shows both, and `AppState` holds the last check.

use super::{CopyKind, Outcome, PlanAction, PlanLine, UpgradeError, UpgradePlan};

/// What the last check found: this TUI's copy and the other copy on the
/// machine (the desktop app) when one was found, the app first
/// ([`discover::app_first`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeCheck {
    pub plans: Vec<UpgradePlan>,
}

impl UpgradeCheck {
    /// The badge's text: the headline of the first copy that is behind, the
    /// same words the desktop app's notice uses. `None` while every copy is
    /// current.
    pub fn notice(&self) -> Option<String> {
        self.notice_after_install(false)
    }

    /// As [`Self::notice`], but passing over this TUI's own copy when
    /// `tui_installed`: its newer build is already on disk and only a restart
    /// is left.
    pub fn notice_after_install(&self, tui_installed: bool) -> Option<String> {
        self.plans
            .iter()
            .find(|plan| {
                !(tui_installed && is_this_tui(plan)) && plan.action != PlanAction::UpToDate
            })
            .map(UpgradePlan::headline)
    }

    /// The index of this TUI's own copy among [`Self::plans`].
    pub fn this_tui(&self) -> Option<usize> {
        self.plans.iter().position(is_this_tui)
    }
}

/// Whether `plan` is for the copy this TUI runs from: the CLI, since the TUI
/// is the CLI's binary ([`check`] plans the desktop app beside it).
pub fn is_this_tui(plan: &UpgradePlan) -> bool {
    plan.installation.copy == CopyKind::Cli
}

/// What one upgrade did, in the core's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub ok: bool,
    pub lines: Vec<PlanLine>,
    /// Set when this TUI's own copy now has the newer build on disk
    /// (replaced, installed, or upgraded by Homebrew): the core's line saying
    /// to restart. `None` for a staged copy, whose command the user has still
    /// to run, and for the desktop app.
    pub tui_restart: Option<PlanLine>,
}

impl RunResult {
    /// A finished upgrade of `plan`. When the copy is the one this TUI runs
    /// from (`this_tui`), the core's restart line follows the outcome.
    pub fn from_outcome(plan: &UpgradePlan, outcome: &Outcome, this_tui: bool) -> Self {
        Self::from_outcome_and_hooks(plan, outcome, Vec::new(), this_tui)
    }

    /// [`Self::from_outcome`] with what the core says about the agents' hooks
    /// after it ([`crate::self_upgrade::agent_hooks::after_upgrade`]), ahead
    /// of the restart line.
    pub fn from_outcome_and_hooks(
        plan: &UpgradePlan,
        outcome: &Outcome,
        hooks: Vec<PlanLine>,
        this_tui: bool,
    ) -> Self {
        let mut lines = outcome.items();
        lines.extend(hooks);
        let restart = if this_tui {
            outcome.tui_restart_line(&plan.latest)
        } else {
            None
        };
        lines.extend(restart.clone());
        Self {
            ok: outcome.upgraded(),
            lines,
            tui_restart: restart.filter(|_| outcome.installed()),
        }
    }

    /// A failed upgrade: the error, then what the core says to do instead.
    pub fn from_error(error: &UpgradeError) -> Self {
        let mut lines = vec![PlanLine::Text(error.to_string())];
        lines.extend(error.fallback());
        Self {
            ok: false,
            lines,
            tui_restart: None,
        }
    }
}
