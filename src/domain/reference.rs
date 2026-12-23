//! References to the application's own records.

use super::text;
use crate::error::{Error, Result};

/// A record of the application, named by its type and its key: the document an entry comes from, the party of a line,
/// the actor of an operation, the owner of a ledger.
///
/// The ledger stores both strings as they are and never looks the record up. Integer, UUID and ULID keys all work.
/// Never change the type string of a kind of record once it was used: another type is another idempotency key and
/// another party.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Reference {
    /// The kind of record, e.g. `customer`. At most 100 characters; a party's has no `:`.
    pub kind: String,
    /// The record's key as text. At most 64 characters, 128 for the source document of an entry.
    pub id: String,
}

impl Reference {
    /// A reference to the record `id` of the kind `kind`. The limits are checked where it is used. The record must have its
    /// own id by now: 0 for every record not saved yet makes them all one.
    pub fn new(kind: impl Into<String>, id: impl ToString) -> Self {
        Self { kind: kind.into(), id: id.to_string() }
    }

    /// Refused here, not as a database error: an empty half (every such record would be one and the same), or one that
    /// does not fit its column.
    pub(crate) fn assert_storable(&self, what: &str) -> Result<()> {
        if self.kind.is_empty() || self.id.is_empty() {
            return Err(Error::InvalidArgument(format!(
                "{what} needs a type and a key (got '{}:{}').",
                self.kind, self.id
            )));
        }
        text::assert_storable(&self.kind, &format!("{what}'s type"), Some(100))?;
        text::assert_storable(&self.id, &format!("{what}'s key"), Some(64))
    }

    /// As [`assert_storable`](Self::assert_storable), for the party of a line.
    pub(crate) fn assert_party(&self) -> Result<()> {
        if self.kind.contains(':') {
            // Party balances are keyed "type:id"; a colon in the type would make two parties share a key.
            return Err(Error::InvalidArgument(format!("A party's type cannot contain ':' (got {}).", self.kind)));
        }
        self.assert_storable("A party")
    }
}

/// Lets the application's own types be given wherever a [`Reference`] is expected.
///
/// ```
/// use general_ledger::{AsReference, Reference};
///
/// struct Customer {
///     id: i64,
/// }
///
/// impl AsReference for Customer {
///     fn as_reference(&self) -> Reference {
///         Reference::new("customer", self.id)
///     }
/// }
/// ```
pub trait AsReference {
    /// The type and key this record is stored under.
    fn as_reference(&self) -> Reference;
}

impl AsReference for Reference {
    fn as_reference(&self) -> Reference {
        self.clone()
    }
}

impl<T: AsReference + ?Sized> AsReference for &T {
    fn as_reference(&self) -> Reference {
        (**self).as_reference()
    }
}
