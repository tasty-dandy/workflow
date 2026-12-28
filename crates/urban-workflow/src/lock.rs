//! Verrou par dossier : les événements d'un même dossier s'évaluent un par
//! un.

use std::collections::HashSet;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

use crate::error::{Error, ErrorKind, Result};

/// Verrou obtenu ; le détruire le libère.
pub trait LockGuard {}

impl<T> LockGuard for T {}

/// Fournit des verrous par clé. À remplacer par un verrou partagé (base de
/// données, Redis…) si plusieurs processus évaluent les mêmes dossiers.
pub trait Locker: Send + Sync {
    /// Attend puis prend le verrou `key`.
    fn lock(&self, key: u32) -> Result<Box<dyn LockGuard + '_>>;
}

/// Verrou en mémoire, limité au processus.
#[derive(Debug)]
pub struct MemoryLocker {
    timeout: Duration,
    locked: Mutex<HashSet<u32>>,
    released: Condvar,
}

impl Default for MemoryLocker {
    fn default() -> Self {
        Self::new(Duration::from_secs(3))
    }
}

impl MemoryLocker {
    /// Un verrou qui abandonne après `timeout`.
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            locked: Mutex::default(),
            released: Condvar::new(),
        }
    }
}

impl Locker for MemoryLocker {
    fn lock(&self, key: u32) -> Result<Box<dyn LockGuard + '_>> {
        let mut locked = self.locked.lock().unwrap_or_else(PoisonError::into_inner);
        // L'horloge n'est consultée que s'il faut attendre : elle n'existe
        // pas partout (WebAssembly).
        if locked.contains(&key) {
            (locked, _) = self
                .released
                .wait_timeout_while(locked, self.timeout, |locked| locked.contains(&key))
                .unwrap_or_else(PoisonError::into_inner);
        }
        if !locked.insert(key) {
            return Err(Error::new(
                ErrorKind::LockFailed,
                format!("lock failed for key {key}"),
            ));
        }
        Ok(Box::new(MemoryGuard { locker: self, key }))
    }
}

struct MemoryGuard<'a> {
    locker: &'a MemoryLocker,
    key: u32,
}

impl Drop for MemoryGuard<'_> {
    fn drop(&mut self) {
        let mut locked = self
            .locker
            .locked
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locked.remove(&self.key);
        self.locker.released.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_held_until_its_guard_is_dropped() {
        let locker = MemoryLocker::new(Duration::from_millis(10));
        let held = locker.lock(1);
        assert!(held.is_ok());
        assert!(locker.lock(2).is_ok());
        let refused = locker.lock(1).err().map(|error| error.kind());
        assert_eq!(refused, Some(ErrorKind::LockFailed));
        drop(held);
        assert!(locker.lock(1).is_ok());
    }
}
