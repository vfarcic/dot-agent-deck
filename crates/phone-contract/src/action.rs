//! What an agent asks to be allowed to do, whole, and the digest a person
//! signs.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use crate::value::{Digest, Invalid, present};

/// The most bytes that go into a digest. A larger action counts as not whole.
pub const MAX_ACTION_BYTES: usize = 32 * 1024;

/// A whole action. One that misses anything cannot be made: a command or a
/// relative path without the absolute directory it belongs to, a file change
/// that says nothing, or more than [`MAX_ACTION_BYTES`].
///
/// `Debug` shows its digest and none of its text, and that of its parts
/// nothing but what they are.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawAction", into = "RawAction")]
pub struct Action {
    tool: String,
    directory: Option<String>,
    what: What,
    fields: Vec<Field>,
}

#[derive(Clone, PartialEq, Eq)]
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
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub value: String,
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({:?}, digest {:?})", self.what, self.digest())
    }
}

impl fmt::Debug for What {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Command(_) => "a command",
            Self::Files(_) => "file changes",
            Self::Dialog { .. } => "a dialog",
            Self::Other => "another action",
        })
    }
}

impl fmt::Debug for FileChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(file change)")
    }
}

impl fmt::Debug for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(field)")
    }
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
        let absolute = |directory: &str| directory.starts_with('/');
        if needs_directory && !directory.as_deref().is_some_and(absolute) {
            return Err(Invalid("an action without its whole directory"));
        }
        let action = Self {
            tool,
            directory,
            what,
            fields,
        };
        let mut left = MAX_ACTION_BYTES;
        action
            .digest_input(&mut |bytes| {
                left = left.checked_sub(bytes.len())?;
                Some(())
            })
            .ok_or(Invalid("an action that is too large"))?;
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
        let mut hash = sha2::Sha256::new();
        self.digest_input(&mut |bytes| {
            hash.update(bytes);
            Some(())
        })
        .expect("an action is at most MAX_ACTION_BYTES long");
        crate::value::Bytes(hash.finalize().into())
    }

    /// Hands what the digest covers to `out`, piece by piece. Ends with `None`
    /// at the first piece that `out` does not take.
    fn digest_input(&self, out: Out<'_>) -> Option<()> {
        put(out, b"dot-deck phone action v1")?;
        out(&[match self.what {
            What::Command(_) => 1,
            What::Files(_) => 2,
            What::Dialog { .. } => 3,
            What::Other => 4,
        }])?;
        put(out, self.tool.as_bytes())?;
        put_optional(out, self.directory.as_deref())?;
        match &self.what {
            What::Command(command) => put(out, command.as_bytes())?,
            What::Files(files) => {
                put_count(out, files.len())?;
                for file in files {
                    put(out, file.path.as_bytes())?;
                    put_optional(out, file.old.as_deref())?;
                    put_optional(out, file.new.as_deref())?;
                }
            }
            What::Dialog { title, message } => {
                put(out, title.as_bytes())?;
                put_optional(out, message.as_deref())?;
            }
            What::Other => {}
        }
        put_count(out, self.fields.len())?;
        for field in &self.fields {
            put(out, field.name.as_bytes())?;
            put(out, field.value.as_bytes())?;
        }
        Some(())
    }
}

type Out<'a> = &'a mut dyn FnMut(&[u8]) -> Option<()>;

/// As [`crate::put`]. `None` also for a text longer than its length can say.
fn put(out: Out<'_>, bytes: &[u8]) -> Option<()> {
    put_count(out, bytes.len())?;
    out(bytes)
}

fn put_count(out: Out<'_>, count: usize) -> Option<()> {
    out(&u32::try_from(count).ok()?.to_be_bytes())
}

fn put_optional(out: Out<'_>, text: Option<&str>) -> Option<()> {
    match text {
        None => out(&[0]),
        Some(text) => {
            out(&[1])?;
            put(out, text.as_bytes())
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
