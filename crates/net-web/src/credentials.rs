//! The `Credentials` port in a browser. The keys live in the relay's secrets (`wrangler secret
//! put`), never in the page: a venue is handed a placeholder (`{{secret:TIINGO_TOKEN}}`) where its
//! key goes, in a header, a URL or a socket message, and the relay writes the key in on its way
//! out, for the hosts that key is bound to. Which keys the relay holds is read from it at start
//! (`GET /relay/config`), so the app shows a venue as configured or not as it does natively.

use crate::relay::placeholder;
use crate::spin::SpinLock;
use degenview_market::ports::credentials::{AlpacaAuth, Credentials};
use degenview_market_core::market::oanda::{OandaCredentials, OandaEnvironment};
use serde::Deserialize;
use std::sync::atomic::{AtomicU64, Ordering};

/// The secret names the relay fills in. `web/worker/src/secrets.ts` binds each to its hosts.
pub mod names {
    pub const ALPACA_KEY_ID: &str = "ALPACA_KEY_ID";
    pub const ALPACA_SECRET: &str = "ALPACA_SECRET";
    pub const OANDA_TOKEN: &str = "OANDA_TOKEN";
    pub const CMC_KEY: &str = "CMC_KEY";
    pub const TIINGO_TOKEN: &str = "TIINGO_TOKEN";
    pub const TWELVEDATA_KEY: &str = "TWELVEDATA_KEY";
    pub const BITPANDA_KEY: &str = "BITPANDA_KEY";
}

/// What `GET /relay/config` answers: the names of the secrets the relay holds, and the Oanda
/// account (an id, not a secret) and whether it is a practice account.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct RelayKeys {
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub oanda_account: Option<String>,
    #[serde(default)]
    pub oanda_practice: bool,
}

/// The keys the relay said it holds, for [`RelayCredentials::shared`]: empty until
/// [`set_relay_keys`] is called at start (`web::load_relay_keys`).
static SHARED: SpinLock<Option<RelayKeys>> = SpinLock::new(None);
/// Changes each time [`set_relay_keys`] is called, for `alpaca_login_stamp`.
static STAMP: AtomicU64 = AtomicU64::new(0);

/// What the relay holds, as read from `GET /relay/config`. Venues built before this was called
/// see the new keys at their next request.
pub fn set_relay_keys(keys: RelayKeys) {
    *SHARED.lock() = Some(keys);
    STAMP.fetch_add(1, Ordering::AcqRel);
}

pub struct RelayCredentials {
    /// `None`: the shared keys, read at each question.
    fixed: Option<RelayKeys>,
}

impl RelayCredentials {
    /// Over these keys, whatever the relay later says (tests).
    pub fn new(keys: RelayKeys) -> Self {
        Self { fixed: Some(keys) }
    }

    /// Over the keys the app was told at start ([`set_relay_keys`]).
    pub fn shared() -> Self {
        Self { fixed: None }
    }

    fn keys(&self) -> RelayKeys {
        match &self.fixed {
            Some(keys) => keys.clone(),
            None => SHARED.lock().clone().unwrap_or_default(),
        }
    }

    fn holds(&self, name: &str) -> bool {
        self.keys().secrets.iter().any(|held| held == name)
    }

    fn placeholder_if_held(&self, name: &str) -> Option<String> {
        self.holds(name).then(|| placeholder(name))
    }
}

impl Credentials for RelayCredentials {
    fn alpaca(&self) -> Option<AlpacaAuth> {
        (self.holds(names::ALPACA_KEY_ID) && self.holds(names::ALPACA_SECRET)).then(|| {
            AlpacaAuth::keys(
                &placeholder(names::ALPACA_KEY_ID),
                &placeholder(names::ALPACA_SECRET),
            )
        })
    }

    fn alpaca_login_stamp(&self) -> u64 {
        STAMP.load(Ordering::Acquire)
    }

    fn oanda(&self) -> Option<OandaCredentials> {
        let keys = self.keys();
        let account_id = keys.oanda_account.clone()?;
        let access_token = self.placeholder_if_held(names::OANDA_TOKEN)?;
        Some(OandaCredentials {
            account_id,
            access_token,
            environment: if keys.oanda_practice {
                OandaEnvironment::Practice
            } else {
                OandaEnvironment::Live
            },
        })
    }

    fn cmc(&self) -> Option<String> {
        self.placeholder_if_held(names::CMC_KEY)
    }

    fn tiingo(&self) -> Option<String> {
        self.placeholder_if_held(names::TIINGO_TOKEN)
    }

    fn twelvedata(&self) -> Option<String> {
        self.placeholder_if_held(names::TWELVEDATA_KEY)
    }

    fn bitpanda(&self) -> Option<String> {
        self.placeholder_if_held(names::BITPANDA_KEY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_keys_the_relay_holds_are_offered_and_only_as_placeholders() {
        let credentials = RelayCredentials::new(
            serde_json::from_str(
                r#"{"secrets":["ALPACA_KEY_ID","ALPACA_SECRET","TIINGO_TOKEN"],"oanda_account":"001-1"}"#,
            )
            .unwrap(),
        );
        let alpaca = credentials.alpaca().unwrap();
        assert_eq!(
            alpaca.headers(),
            [
                ("APCA-API-KEY-ID", "{{secret:ALPACA_KEY_ID}}"),
                ("APCA-API-SECRET-KEY", "{{secret:ALPACA_SECRET}}"),
            ]
        );
        assert_eq!(credentials.tiingo().unwrap(), "{{secret:TIINGO_TOKEN}}");
        assert_eq!(credentials.cmc(), None);
        assert!(credentials.oanda().is_none(), "no token held");
    }

    #[test]
    fn the_shared_credentials_follow_what_the_relay_said_at_start() {
        let credentials = RelayCredentials::shared();
        let before = credentials.alpaca_login_stamp();
        set_relay_keys(RelayKeys {
            secrets: vec!["CMC_KEY".to_owned()],
            ..RelayKeys::default()
        });
        assert_eq!(credentials.cmc().unwrap(), "{{secret:CMC_KEY}}");
        assert_ne!(credentials.alpaca_login_stamp(), before);
    }
}
