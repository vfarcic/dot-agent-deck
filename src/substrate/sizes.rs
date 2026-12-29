//! PRD #2662 M9g: how large one agent's sandbox is, and who said so.
//!
//! Each number stands on its own, and the one who is closest to the start
//! wins: a person, the orchestrator that delegates, the agent that started
//! it, the project file, the deck's default. There is no maximum.

use serde::{Deserialize, Serialize};

use super::settings::{SizeSettings, validate_value};
use crate::agent_pty::AgentPtyRegistry;

/// Who named a number.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GivenBy {
    Project,
    /// The agent that started it, such as its dispatcher.
    Starter,
    Orchestrator,
    Person,
    /// Also one that a newer deck names.
    #[default]
    #[serde(other)]
    Deck,
}

impl GivenBy {
    fn words(self) -> &'static str {
        match self {
            GivenBy::Deck => "the deck's default",
            GivenBy::Project => "from the project file",
            GivenBy::Starter => "from the agent that started it",
            GivenBy::Orchestrator => "from its orchestrator",
            GivenBy::Person => "given for this start",
        }
    }
}

/// One of its two numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amount {
    pub value: String,
    #[serde(default)]
    pub by: GivenBy,
}

/// The size of one agent's sandbox. A number is absent only where the deck's
/// default is not known.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSize {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<Amount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<Amount>,
}

/// A size that was given for a start, and by whom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Given {
    pub size: SizeSettings,
    pub by: GivenBy,
}

impl AgentSize {
    /// The default of `registry`'s deck.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn of_the_deck(registry: &AgentPtyRegistry) -> Self {
        let install = registry.deck_kind().install().map(|i| &i.default_size);
        let saved = super::settings::load_from(&registry.deck_network().settings_path());
        let mut size = Self::default();
        if let Some(install) = install {
            size.put(&install.cpu, &install.memory, GivenBy::Deck);
        }
        // One that cannot be read is refused at the start, with the reason.
        if let Ok(saved) = saved {
            size.over(&saved.size, GivenBy::Deck);
        }
        size
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    fn put(&mut self, cpu: &str, memory: &str, by: GivenBy) {
        let size = SizeSettings {
            cpu: Some(cpu.to_string()),
            memory: Some(memory.to_string()),
        };
        self.over(&size, by);
    }

    /// Put each number that `size` names over the one there is.
    pub fn over(&mut self, size: &SizeSettings, by: GivenBy) {
        for (named, own) in [(&size.cpu, &mut self.cpu), (&size.memory, &mut self.memory)] {
            if let Some(value) = named.clone() {
                *own = Some(Amount { value, by });
            }
        }
    }

    /// The numbers alone.
    pub fn numbers(&self) -> SizeSettings {
        let value = |amount: &Option<Amount>| amount.as_ref().map(|a| a.value.clone());
        SizeSettings {
            cpu: value(&self.cpu),
            memory: value(&self.memory),
        }
    }

    /// It in words, with who named it: "2 CPU, 8Gi memory (the deck's
    /// default)". Empty when neither number is known.
    pub fn words(&self) -> String {
        let cpu = self
            .cpu
            .as_ref()
            .map(|a| (format!("{} CPU", a.value), a.by));
        let memory = self
            .memory
            .as_ref()
            .map(|a| (format!("{} memory", a.value), a.by));
        let said = match (cpu, memory) {
            (Some((cpu, by)), Some((memory, too))) if by == too => {
                format!("{cpu}, {memory} ({})", by.words())
            }
            (cpu, memory) => cpu
                .into_iter()
                .chain(memory)
                .map(|(amount, by)| format!("{amount} ({})", by.words()))
                .collect::<Vec<_>>()
                .join(", "),
        };
        // From another machine, or a file of a repository.
        crate::untrusted_text::visible(&said)
    }
}

/// PRD #2662 M9i: twice `memory`, in its own unit: what is suggested for an
/// agent that used more than it. `None` when that is no size.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn twice(memory: &str) -> Option<String> {
    let unit = memory.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let number: f64 = memory.strip_suffix(unit)?.parse().ok()?;
    let twice = format!("{}{unit}", number * 2.0);
    super::settings::parse_bytes(&twice).ok().map(|_| twice)
}

/// `size` as it was typed or read, without the numbers that are left empty,
/// or why the deck does not take it, never with the value.
pub fn checked(size: &SizeSettings) -> Result<SizeSettings, String> {
    let number = |label: &str, key: &str, value: &Option<String>| {
        let value = value.as_deref().map(str::trim).filter(|v| !v.is_empty());
        value
            .map(|value| validate_value(key, value).map_err(|why| format!("{label}: {why}")))
            .transpose()
    };
    Ok(SizeSettings {
        cpu: number("CPU", "size.cpu", &size.cpu)?,
        memory: number("Memory", "size.memory", &size.memory)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn size(cpu: &str, memory: &str) -> SizeSettings {
        let some = |v: &str| (!v.is_empty()).then(|| v.to_string());
        SizeSettings {
            cpu: some(cpu),
            memory: some(memory),
        }
    }

    /// Scenario: The deck's default is 2 CPU and 8Gi, the project file names 16Gi and a person 500m. Each number is the one of whoever is closest to the start, and what both clients show says who named it.
    #[spec("substrate/sizes/001")]
    #[test]
    fn sizes_001_each_number_says_who_named_it() {
        let mut one = AgentSize::default();
        assert_eq!(one.words(), "");
        one.over(&size("2", "8Gi"), GivenBy::Deck);
        assert_eq!(one.words(), "2 CPU, 8Gi memory (the deck's default)");
        one.over(&size("", "16Gi"), GivenBy::Project);
        assert_eq!(
            one.words(),
            "2 CPU (the deck's default), 16Gi memory (from the project file)"
        );
        one.over(&size("500m", ""), GivenBy::Person);
        assert_eq!(one.numbers(), size("500m", "16Gi"));
        let kept = serde_json::to_string(&one).unwrap();
        assert_eq!(serde_json::from_str::<AgentSize>(&kept).unwrap(), one);
    }

    /// Scenario: An agent used more than the memory it had. What is suggested for the next one is twice that, in the unit it was written in, and nothing where that is no size.
    #[spec("substrate/memory/006")]
    #[test]
    fn memory_006_twice_the_memory_is_suggested() {
        for (had, suggested) in [("8Gi", "16Gi"), ("1.5Gi", "3Gi"), ("500M", "1000M")] {
            assert_eq!(twice(had).as_deref(), Some(suggested));
        }
        for none in ["", "Gi", "lots", "9999999999999999999Gi"] {
            assert_eq!(twice(none), None, "{none}");
        }
    }

    /// Scenario: A size is given with spaces around it, with a number left empty, and then as zero, as a negative number, as words, as a number of a thousand digits, as a one after a thousand zeros and as what looks like a token. The first two are taken; the rest are refused saying which number it is, without repeating it.
    #[spec("substrate/sizes/002")]
    #[test]
    fn sizes_002_a_number_that_is_not_a_size_is_refused() {
        assert_eq!(checked(&size(" 2 ", "16Gi")), Ok(size("2", "16Gi")));
        assert_eq!(checked(&size(" ", "")), Ok(size("", "")));
        let long = "9".repeat(1000);
        let token = format!("ghp_{}", "a".repeat(36));
        let zeros = format!("{}1", "0".repeat(1000));
        for (cpu, memory) in [
            (zeros.as_str(), ""),
            ("", zeros.as_str()),
            ("0", ""),
            ("-1", ""),
            ("lots", ""),
            (long.as_str(), ""),
            (token.as_str(), ""),
            ("", "0Gi"),
            ("", "-1Gi"),
            ("", "big"),
            ("", long.as_str()),
        ] {
            let why = checked(&size(cpu, memory)).unwrap_err();
            let label = if cpu.is_empty() { "Memory: " } else { "CPU: " };
            assert!(why.starts_with(label), "{why}");
            for value in [&long, &zeros, &token] {
                assert!(!why.contains(value.as_str()), "{why}");
            }
        }
    }
}
