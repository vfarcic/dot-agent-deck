//! PRD #2662 M9g: how large one agent's sandbox is and which image it runs,
//! and who said so.
//!
//! Each of the three stands on its own, and the one who is closest to the start
//! wins: a person, the orchestrator that delegates, the agent that started
//! it, the project file, the deck's default. There is no maximum.

use serde::{Deserialize, Serialize};

use super::settings::{SizeSettings, hidden_characters_refused, validate_value};
use crate::agent_pty::AgentPtyRegistry;

/// Who named a number or an image.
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

/// One of its two numbers, or its image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amount {
    pub value: String,
    #[serde(default)]
    pub by: GivenBy,
}

/// The size and the image of one agent's sandbox. One is absent only where
/// the deck's default is not known.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSize {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<Amount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<Amount>,
    /// The image it runs, pinned by digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<Amount>,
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
        let install = registry.deck_kind().install();
        let saved = super::settings::load_from(&registry.deck_network().settings_path());
        let mut size = Self::default();
        if let Some(install) = install {
            let installed = SizeSettings {
                cpu: Some(install.default_size.cpu.clone()),
                memory: Some(install.default_size.memory.clone()),
                image: Some(install.agent_image.clone()),
            };
            size.over(&installed, GivenBy::Deck);
        }
        // One that cannot be read is refused at the start, with the reason.
        if let Ok(saved) = saved {
            let saved = SizeSettings {
                image: saved.image,
                ..saved.size
            };
            size.over(&saved, GivenBy::Deck);
        }
        size
    }

    /// Put each number, and the image, that `size` names over the one there
    /// is.
    pub fn over(&mut self, size: &SizeSettings, by: GivenBy) {
        for (named, own) in [
            (&size.cpu, &mut self.cpu),
            (&size.memory, &mut self.memory),
            (&size.image, &mut self.image),
        ] {
            if let Some(value) = named.clone() {
                *own = Some(Amount { value, by });
            }
        }
    }

    /// The numbers and the image alone.
    pub fn numbers(&self) -> SizeSettings {
        let value = |amount: &Option<Amount>| amount.as_ref().map(|a| a.value.clone());
        SizeSettings {
            cpu: value(&self.cpu),
            memory: value(&self.memory),
            image: value(&self.image),
        }
    }

    /// The image in full, with who named it. `None` when it is not known.
    pub fn image_words(&self) -> Option<String> {
        let image = self.image.as_ref()?;
        let said = format!("{} ({})", image.value, image.by.words());
        Some(crate::untrusted_text::visible(&said))
    }

    /// An image that is not the deck's, in short ([`short_image`]), with who
    /// named it: what a card, a tile and an answer say of it.
    pub fn own_image(&self) -> Option<String> {
        let image = self.image.as_ref().filter(|i| i.by != GivenBy::Deck)?;
        Some(format!(
            "{} ({})",
            short_image(&image.value),
            image.by.words()
        ))
    }

    /// [`Self::words`], with an image that is not the deck's.
    pub fn words_and_image(&self) -> String {
        let image = self.own_image().map(|image| format!("the image {image}"));
        let size = Some(self.words()).filter(|words| !words.is_empty());
        size.into_iter().chain(image).collect::<Vec<_>>().join(", ")
    }

    /// The numbers in words, with who named them: "2 CPU, 8Gi memory (the deck's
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

/// `image` as it fits a line: the last part of its name and the start of its
/// digest, `tools@sha256:1a2b3c4d5e6f…`.
pub fn short_image(image: &str) -> String {
    const DIGITS: usize = 12;
    let (name, digest) = image.rsplit_once("@sha256:").unwrap_or((image, ""));
    let mut short = name.rsplit('/').next().unwrap_or(name).to_string();
    if !digest.is_empty() {
        let digits: String = digest.chars().take(DIGITS).collect();
        short.push_str(&format!("@sha256:{digits}…"));
    }
    // From another machine, or a file of a repository.
    crate::untrusted_text::visible(&short)
}

/// `size` without its image: what is told of a role's size and never asked
/// about, where its image is.
#[cfg(unix)]
pub(crate) fn numbers_of(size: Option<&SizeSettings>) -> Option<SizeSettings> {
    let numbers = SizeSettings {
        image: None,
        ..size?.clone()
    };
    (numbers != SizeSettings::default()).then_some(numbers)
}

/// Which of a role's `size` and `image` the deck does not take, and why.
pub fn refused(size: &SizeSettings) -> Option<(&'static str, String)> {
    let numbers = SizeSettings {
        image: None,
        ..size.clone()
    };
    if let Err(why) = checked(&numbers) {
        return Some(("size", why));
    }
    let image = size.image.as_deref()?;
    let why = match (hidden_characters_refused(image), image.trim()) {
        (Err(why), _) => why,
        (_, "") => "it is empty".to_string(),
        (_, image) => validate_value("image", image).err()?,
    };
    Some(("image", why))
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
    // Before it is trimmed, which would leave one at an end out.
    let image = size.image.as_deref().unwrap_or_default();
    hidden_characters_refused(image).map_err(|why| format!("Image: {why}"))?;
    Ok(SizeSettings {
        cpu: number("CPU", "size.cpu", &size.cpu)?,
        memory: number("Memory", "size.memory", &size.memory)?,
        image: number("Image", "image", &size.image)?,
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
            image: None,
        }
    }

    fn image(name: &str) -> String {
        format!(
            "registry.example.com/acme/{name}@sha256:{}",
            "1a2b3c4d".repeat(8)
        )
    }

    fn with_image(name: &str) -> SizeSettings {
        SizeSettings {
            image: Some(image(name)),
            ..SizeSettings::default()
        }
    }

    /// Scenario: The deck has an image, the project file names another for a role, and a person one for this start. The agent gets the one of whoever is closest to the start, beside the size it has anyway. A card says it in short with who named it, and nothing while it is the deck's own.
    #[spec("substrate/sizes/008")]
    #[test]
    fn sizes_008_an_image_says_who_named_it() {
        let mut one = AgentSize::default();
        assert_eq!((one.image_words(), one.own_image()), (None, None));
        one.over(&size("2", "8Gi"), GivenBy::Deck);
        one.over(&with_image("deck"), GivenBy::Deck);
        assert_eq!(one.own_image(), None);
        assert_eq!(one.words_and_image(), one.words());
        let full = format!("{} (the deck's default)", image("deck"));
        assert_eq!(one.image_words(), Some(full));

        one.over(&with_image("tools"), GivenBy::Project);
        let short = "tools@sha256:1a2b3c4d1a2b… (from the project file)";
        assert_eq!(one.own_image().as_deref(), Some(short));
        assert_eq!(one.words(), "2 CPU, 8Gi memory (the deck's default)");
        assert_eq!(
            one.words_and_image(),
            format!("2 CPU, 8Gi memory (the deck's default), the image {short}")
        );
        one.over(&with_image("mine"), GivenBy::Person);
        one.over(&size("4", ""), GivenBy::Person);
        let named = one.numbers();
        assert_eq!(named.image, Some(image("mine")));
        assert_eq!(named.memory.as_deref(), Some("8Gi"));
        let kept = serde_json::to_string(&one).unwrap();
        assert_eq!(serde_json::from_str::<AgentSize>(&kept).unwrap(), one);

        // What the settings file's `[size]` table says of an image is not the
        // deck's setting, and is never used.
        let text = format!("[size]\ncpu = \"2\"\nimage = \"{}\"\n", image("tools"));
        let saved = super::super::settings::parse(&text).unwrap();
        assert_eq!(saved.size, size("2", ""));
        assert_eq!(saved.get("size.image"), None);
        assert!(validate_value("size.image", &image("tools")).is_err());
    }

    /// Scenario: An image is given for a start by its tag alone, with a space, with a digest that is cut, at a length no registry has, and with a password in it. Each is refused, naming the image as what is wrong, and the password is not repeated.
    #[spec("substrate/sizes/009")]
    #[test]
    fn sizes_009_an_image_without_a_digest_is_refused() {
        let named = |image: &str| SizeSettings {
            image: Some(image.to_string()),
            ..size("2", "")
        };
        let good = image("tools");
        assert_eq!(checked(&named(&format!(" {good} "))), Ok(named(&good)));
        assert_eq!(checked(&named(" ")), Ok(size("2", "")));
        assert_eq!(refused(&named(&good)), None);
        let long = format!("{}/{good}", "a".repeat(512));
        let secret = format!("https://me:s3cret@{good}");
        for bad in [
            "registry.example.com/tools:1.0",
            "tools @sha256:1a",
            "tools@sha256:1a",
            long.as_str(),
            secret.as_str(),
        ] {
            let why = checked(&named(bad)).unwrap_err();
            assert!(why.starts_with("Image: "), "{why}");
            assert!(!why.contains("s3cret"), "{why}");
            let (what, why) = refused(&named(bad)).unwrap();
            assert_eq!(what, "image", "{why}");
        }
        let both = SizeSettings {
            cpu: Some("lots".into()),
            ..named("tools")
        };
        assert_eq!(refused(&both).unwrap().0, "size");
    }

    /// Scenario: An image is typed for a start, written in a project file and set as the deck's. A name with a tab before it, a line break after it, an invisible character in it, a backslash, an address with a scheme or an upper-case path is refused in each place, without repeating it. The names a registry can have are taken, spaces around them left out.
    #[spec("substrate/sizes/015")]
    #[test]
    fn sizes_015_an_image_has_a_name_that_a_registry_can_have() {
        use crate::substrate::settings::SubstrateSettings;
        let digest = format!("@sha256:{}", "1a2b3c4d".repeat(8));
        let named = |image: String| SizeSettings {
            image: Some(image),
            ..SizeSettings::default()
        };
        let host = "registry.example.com";
        for bad in [
            format!("\t{host}/tools{digest}"),
            format!("{host}/tools{digest}\n"),
            format!("{host}/to\u{200b}ols{digest}"),
            format!("{host}/tools\\u{{200b}}{digest}"),
            format!("https://{host}/tools{digest}"),
            format!("{host}/Tools{digest}"),
            format!("{host}//tools{digest}"),
            format!("{host}/tools-{digest}"),
            format!("{host}/tools:-1{digest}"),
            format!("{host}/tools:1:2{digest}"),
            format!("{host}/$(tools){digest}"),
            format!("{host}/{}{digest}", "a".repeat(256)),
        ] {
            let why = checked(&named(bad.clone())).unwrap_err();
            assert!(why.starts_with("Image: "), "{bad:?}: {why}");
            assert!(!why.contains(host), "{bad:?}: {why}");
            let (which, _) = refused(&named(bad.clone())).expect("the project file's");
            assert_eq!(which, "image", "{bad:?}");
            let mut deck = SubstrateSettings::default();
            assert!(deck.apply("image", &bad).is_err(), "{bad:?}");
        }
        for good in [
            "tools",
            "acme/tools:1.0",
            "localhost:5001/dot-agent-deck-agent",
            "Registry.example.com/a/b__c/d--e/f.g:V1_2",
            "[::1]:5000/tools",
        ] {
            let image = format!("{good}{digest}");
            let taken = checked(&named(format!(" {image} "))).unwrap();
            assert_eq!(taken.image.as_ref(), Some(&image));
            assert_eq!(refused(&named(image.clone())), None, "{good}");
            let mut deck = SubstrateSettings::default();
            assert_eq!(deck.apply("image", &image), Ok(()), "{good}");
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
