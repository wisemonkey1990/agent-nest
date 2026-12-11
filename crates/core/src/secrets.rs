//! Where API keys live. The desktop app plugs in the operating system's
//! credential store (Windows Credential Manager); tests use memory.

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{anyhow, Result};

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

/// Key under which a provider's API key is stored.
pub fn provider_key(provider_id: &str) -> String {
    format!("provider:{provider_id}")
}

#[derive(Default)]
pub struct MemorySecrets {
    inner: Mutex<HashMap<String, String>>,
}

impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>> {
        let m = self.inner.lock().map_err(|_| anyhow!("lock poisoned"))?;
        Ok(m.get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        let mut m = self.inner.lock().map_err(|_| anyhow!("lock poisoned"))?;
        m.insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        let mut m = self.inner.lock().map_err(|_| anyhow!("lock poisoned"))?;
        m.remove(key);
        Ok(())
    }
}
