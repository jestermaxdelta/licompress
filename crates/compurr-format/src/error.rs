use std::fmt;

#[derive(Debug)]
pub enum FormatError {
    Io(std::io::Error),
    /// Bad magic.
    NotAnArchive,
    /// No valid trailer.
    Truncated,
    NewerVersion {
        major: u8,
    },
    /// The required bits the caller's `supported_features` lacks.
    UnknownFeature {
        bits: u32,
    },
    BadTag {
        offset: u64,
    },
    BadFrame {
        offset: u64,
        why: &'static str,
    },
    BadIndex(&'static str),
    Limit(&'static str),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatError::Io(e) => write!(f, "I/O error: {e}"),
            FormatError::NotAnArchive => f.write_str("not an archive"),
            FormatError::Truncated => f.write_str("the archive is cut short"),
            FormatError::NewerVersion { major } => {
                write!(f, "archive format version {major} is newer than this build")
            }
            FormatError::UnknownFeature { bits } => {
                write!(f, "the archive needs features this build lacks ({bits:#010x})")
            }
            FormatError::BadTag { offset } => write!(f, "bad frame tag at offset {offset}"),
            FormatError::BadFrame { offset, why } => {
                write!(f, "bad frame at offset {offset}: {why}")
            }
            FormatError::BadIndex(why) => write!(f, "bad index: {why}"),
            FormatError::Limit(why) => write!(f, "limit exceeded: {why}"),
        }
    }
}

impl std::error::Error for FormatError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FormatError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for FormatError {
    fn from(e: std::io::Error) -> Self {
        FormatError::Io(e)
    }
}
