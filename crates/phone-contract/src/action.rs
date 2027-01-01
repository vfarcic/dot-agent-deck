//! What an agent asks to be allowed to do, whole, and the digest a person
//! signs.

use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use crate::value::{Digest, Invalid, present};
use crate::{put, put_count};

/// The most bytes that go into a digest. A larger action counts as not whole.
pub const MAX_ACTION_BYTES: usize = 32 * 1024;

/// A whole action. One that misses anything cannot be made: a command or a
/// relative path without its directory, a file change that says nothing, or
/// more than [`MAX_ACTION_BYTES`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawAction", into = "RawAction")]
pub struct Action {
    tool: String,
    directory: Option<String>,
    what: What,
    fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// The whole command.
    Command(String),
    Files(Vec<FileChange>),
    /// A dialog of a Pi extension.
    Dialog {
        title: String,
        message: Option<String>,
    },
    /// Nothing but the tool's name and the fields.
    Other,
}

/// Without `old` the whole file is written with `new`, whatever was in it.
/// Without `new` it is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub old: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub new: Option<String>,
}

/// Another value the tool was given, in the order it was given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub value: String,
}

impl Action {
    pub fn new(
        tool: String,
        directory: Option<String>,
        what: What,
        fields: Vec<Field>,
    ) -> Result<Self, Invalid> {
        let needs_directory = match &what {
            What::Command(_) => true,
            What::Files(files) => {
                if files.is_empty() || files.iter().any(|f| f.old.is_none() && f.new.is_none()) {
                    return Err(Invalid("a file change that says nothing"));
                }
                files.iter().any(|file| !file.path.starts_with('/'))
            }
            What::Dialog { .. } | What::Other => false,
        };
        if needs_directory && directory.is_none() {
            return Err(Invalid("an action without its directory"));
        }
        let action = Self {
            tool,
            directory,
            what,
            fields,
        };
        if action.digest_input().len() > MAX_ACTION_BYTES {
            return Err(Invalid("an action that is too large"));
        }
        Ok(action)
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn directory(&self) -> Option<&str> {
        self.directory.as_deref()
    }

    pub fn what(&self) -> &What {
        &self.what
    }

    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    /// The digest of this action. Each text goes in with its length, and a
    /// missing one differs from an empty one, so no two actions share the
    /// bytes this hashes.
    pub fn digest(&self) -> Digest {
        crate::value::Bytes(sha2::Sha256::digest(self.digest_input()).into())
    }

    fn digest_input(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put(&mut out, b"dot-deck phone action v1");
        out.push(match self.what {
            What::Command(_) => 1,
            What::Files(_) => 2,
            What::Dialog { .. } => 3,
            What::Other => 4,
        });
        put(&mut out, self.tool.as_bytes());
        put_optional(&mut out, self.directory.as_deref());
        match &self.what {
            What::Command(command) => put(&mut out, command.as_bytes()),
            What::Files(files) => {
                put_count(&mut out, files.len());
                for file in files {
                    put(&mut out, file.path.as_bytes());
                    put_optional(&mut out, file.old.as_deref());
                    put_optional(&mut out, file.new.as_deref());
                }
            }
            What::Dialog { title, message } => {
                put(&mut out, title.as_bytes());
                put_optional(&mut out, message.as_deref());
            }
            What::Other => {}
        }
        put_count(&mut out, self.fields.len());
        for field in &self.fields {
            put(&mut out, field.name.as_bytes());
            put(&mut out, field.value.as_bytes());
        }
        out
    }
}

fn put_optional(out: &mut Vec<u8>, text: Option<&str>) {
    match text {
        None => out.push(0),
        Some(text) => {
            out.push(1);
            put(out, text.as_bytes());
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Command,
    Files,
    Dialog,
    Other,
}

/// [`Action`] as JSON has it: the kind as a word, and the parts side by side.
#[derive(Serialize, Deserialize)]
struct RawAction {
    kind: Kind,
    tool: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    directory: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    command: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    files: Option<Vec<FileChange>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    title: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    message: Option<String>,
    fields: Vec<Field>,
}

impl TryFrom<RawAction> for Action {
    type Error = Invalid;

    fn try_from(raw: RawAction) -> Result<Self, Invalid> {
        // A part of another kind would not be in the digest, so it is refused
        // here and not dropped.
        let what = match (raw.kind, raw.command, raw.files, raw.title, raw.message) {
            (Kind::Command, Some(command), None, None, None) => What::Command(command),
            (Kind::Files, None, Some(files), None, None) => What::Files(files),
            (Kind::Dialog, None, None, Some(title), message) => What::Dialog { title, message },
            (Kind::Other, None, None, None, None) => What::Other,
            _ => return Err(Invalid("parts that do not belong to this kind of action")),
        };
        Self::new(raw.tool, raw.directory, what, raw.fields)
    }
}

impl From<Action> for RawAction {
    fn from(action: Action) -> Self {
        let mut raw = Self {
            kind: Kind::Other,
            tool: action.tool,
            directory: action.directory,
            command: None,
            files: None,
            title: None,
            message: None,
            fields: action.fields,
        };
        match action.what {
            What::Command(command) => {
                raw.kind = Kind::Command;
                raw.command = Some(command);
            }
            What::Files(files) => {
                raw.kind = Kind::Files;
                raw.files = Some(files);
            }
            What::Dialog { title, message } => {
                raw.kind = Kind::Dialog;
                raw.title = Some(title);
                raw.message = message;
            }
            What::Other => {}
        }
        raw
    }
}
