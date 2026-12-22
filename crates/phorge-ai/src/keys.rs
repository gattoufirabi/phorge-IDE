//! API keys: in the system's credential store (Windows Credential Manager,
//! macOS Keychain, Secret Service on Linux), never in the settings file.

use crate::Provider;

const SERVICE: &str = "Phorge";

/// Where the key of a provider comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Stored,
    /// This environment variable.
    Env(&'static str),
    Missing,
}

/// A key belongs to one server: the key of OpenAI is never sent to another
/// address set as `base_url`.
fn account(provider: Provider, base_url: &str) -> String {
    let name = match provider {
        Provider::Claude => "claude-api-key",
        Provider::OpenAi => "openai-api-key",
    };
    if base_url.is_empty() {
        name.to_owned()
    } else {
        format!("{name}@{}", base_url.trim_end_matches('/'))
    }
}

fn env_var(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "ANTHROPIC_API_KEY",
        Provider::OpenAi => "OPENAI_API_KEY",
    }
}

fn entry(provider: Provider, base_url: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, &account(provider, base_url)).map_err(|e| e.to_string())
}

/// The key to use, if there is one. Can take a moment: not for the UI thread.
pub fn find(provider: Provider, base_url: &str) -> (Option<String>, KeySource) {
    let stored =
        entry(provider, base_url).and_then(|e| e.get_password().map_err(|e| e.to_string()));
    if let Ok(key) = stored {
        return (Some(key), KeySource::Stored);
    }
    let var = env_var(provider);
    match std::env::var(var) {
        Ok(key) if base_url.is_empty() && !key.trim().is_empty() => {
            (Some(key.trim().to_owned()), KeySource::Env(var))
        }
        _ => (None, KeySource::Missing),
    }
}

/// Stores a key; an empty one removes it.
pub fn store(provider: Provider, base_url: &str, key: &str) -> Result<(), String> {
    let e = entry(provider, base_url)?;
    let key = key.trim();
    if key.is_empty() {
        return match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    e.set_password(key).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_per_server() {
        assert_eq!(account(Provider::OpenAi, ""), "openai-api-key");
        assert_eq!(
            account(Provider::OpenAi, "http://localhost:11434/v1/"),
            "openai-api-key@http://localhost:11434/v1"
        );
        assert_ne!(account(Provider::Claude, ""), account(Provider::OpenAi, ""));
    }
}
