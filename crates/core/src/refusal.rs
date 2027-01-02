/// What a [`Refusal`] is about. Each has an error code of its own in the API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalKind {
    /// The plan or total has no room for that.
    LimitReached,
    /// More is in use than the new plan allows.
    DoesNotFit,
    /// Blocked because of an unpaid bill.
    Unpaid,
    /// Without a plan or total there is nothing.
    NoPlan,
}

/// A limit that does not allow something. One type for all crates, so that a program gets the
/// same answer wherever it meets the limit.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Refusal {
    pub kind: RefusalKind,
    /// For a person, and complete in itself.
    pub message: String,
    /// One sentence for each limit, with numbers.
    pub fields: Vec<(&'static str, String)>,
}

impl Refusal {
    pub fn new(kind: RefusalKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            fields: Vec::new(),
        }
    }

    #[must_use]
    pub fn field(mut self, limit: &'static str, sentence: impl Into<String>) -> Self {
        self.fields.push((limit, sentence.into()));
        self
    }
}

/// An amount of storage for people, as the portals write it: `12.5 GB`, `300 MB`. Never rounded
/// up, so nobody asks for more than is left.
#[must_use]
pub fn storage_words(bytes: i64) -> String {
    const MIB: i64 = 1024 * 1024;
    let (unit, name) = if bytes >= 1024 * MIB {
        (1024 * MIB, "GB")
    } else {
        (MIB, "MB")
    };
    let hundredths = i128::from(bytes.max(0)) * 100 / i128::from(unit);
    let (whole, rest) = (hundredths / 100, hundredths % 100);
    match (rest, rest % 10) {
        (0, _) => format!("{whole} {name}"),
        (_, 0) => format!("{whole}.{} {name}", rest / 10),
        _ => format!("{whole}.{rest:02} {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::storage_words;

    #[test]
    fn storage_is_never_rounded_up() {
        const GIB: i64 = 1024 * 1024 * 1024;
        for (bytes, words) in [
            (0, "0 MB"),
            (-5, "0 MB"),
            (1024 * 1024 * 300, "300 MB"),
            (GIB - 1, "1023.99 MB"),
            (GIB, "1 GB"),
            (GIB * 5 / 2, "2.5 GB"),
            (GIB * 2 - 1, "1.99 GB"),
            (GIB + GIB / 20 + 1, "1.05 GB"),
            (i64::MAX, "8589934591.99 GB"),
        ] {
            assert_eq!(storage_words(bytes), words);
        }
    }
}
