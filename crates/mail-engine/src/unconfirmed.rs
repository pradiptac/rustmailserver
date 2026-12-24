use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the last work on something was cut off, so that the server may still act on
/// an old state. The caller stores it with the claim of the work, before the first
/// call, and takes over what was stored before.
///
/// The order matters: call the server, [`Self::settle`], then store the result. A
/// result that is stored earlier could be the last work ever done on it, and the mark
/// would be forgotten.
#[derive(Debug)]
pub struct Unconfirmed(AtomicBool);

impl From<bool> for Unconfirmed {
    fn from(unconfirmed: bool) -> Self {
        Self(AtomicBool::new(unconfirmed))
    }
}

impl Unconfirmed {
    pub fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Does the refresh if it is necessary. The mark goes only if that succeeds,
    /// whatever the reason of a failure is.
    pub async fn settle<E>(&self, refresh: impl Future<Output = Result<(), E>>) -> Result<(), E> {
        if self.get() {
            refresh.await?;
            self.0.store(false, Ordering::Relaxed);
        }
        Ok(())
    }
}
