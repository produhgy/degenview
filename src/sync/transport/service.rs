//! Which service sync goes through: iCloud (CloudKit, Mac builds with the `icloud` feature) or the
//! user's own Cloudflare Worker and D1 database (`d1`). The engine sees one `TransportFactory`;
//! this one hands each request to the service the user chose on the Sync page.
//!
//! The choice and the server's address are local settings (`sync.service`, `sync.cloudflare.url`,
//! never synced: each device says where it syncs). The server's token is in the system's secure
//! storage and read only when sync starts with Cloudflare chosen, so a Mac on iCloud is never
//! asked for Keychain access. `DEGENVIEW_SYNC_URL` and `DEGENVIEW_SYNC_TOKEN`, when both are set,
//! name the server for the session in place of the saved ones. The browser build has one fixed
//! server, the site it was loaded from.

use super::{EventSink, SyncTransport, TransportFactory};
use crate::i18n::tr;
use crate::store::Store;
use degenview_market_core::lock::lock;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

pub const SERVICE_KEY: &str = "sync.service";
pub const CLOUDFLARE_URL_KEY: &str = "sync.cloudflare.url";

/// Where sync sends and fetches records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncService {
    ICloud,
    Cloudflare,
}

/// Where the Cloudflare server's token is kept (the Keychain in the app, memory in tests).
pub trait TokenSlot: Send + Sync {
    fn read(&self) -> Option<String>;
    fn save(&self, token: &str) -> Result<(), String>;
    /// Without reading it, so without a prompt.
    fn is_saved(&self) -> bool;
}

/// Makes the connection to a Cloudflare server from its address and token.
pub type BuildCloudflare = Box<dyn Fn(String, String) -> Arc<dyn TransportFactory> + Send + Sync>;

enum Cloudflare {
    /// The browser build: the site it was loaded from, nothing to set.
    Fixed(Arc<dyn TransportFactory>),
    /// A desktop build: the server the user names on the Sync page.
    Own {
        build: BuildCloudflare,
        tokens: Box<dyn TokenSlot>,
        /// Address and token from the environment, which win over the saved ones.
        environment: Option<(String, String)>,
    },
}

struct Chosen {
    service: SyncService,
    url: String,
}

/// What the Sync page shows about the choice.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceView {
    pub chosen: SyncService,
    /// Services this build can use, in the order the picker lists them.
    pub offered: Vec<SyncService>,
    /// The server the user sets; `None` where it is fixed (the browser build).
    pub cloudflare: Option<CloudflareView>,
    /// Why the last change was not saved.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CloudflareView {
    pub url: String,
    pub token_saved: bool,
    /// Set by `DEGENVIEW_SYNC_URL` for this session; the page shows it and offers no form.
    pub from_environment: bool,
}

pub struct ServiceSwitch {
    icloud: Option<Arc<dyn TransportFactory>>,
    cloudflare: Cloudflare,
    chosen: Mutex<Chosen>,
}

impl ServiceSwitch {
    /// The browser build: Cloudflare only, through the site's own Worker.
    pub fn fixed_cloudflare(factory: Arc<dyn TransportFactory>) -> Self {
        Self {
            icloud: None,
            cloudflare: Cloudflare::Fixed(factory),
            chosen: Mutex::new(Chosen {
                service: SyncService::Cloudflare,
                url: String::new(),
            }),
        }
    }

    /// A desktop build: iCloud where the build has it, and a Cloudflare server the user names.
    pub fn configurable(
        icloud: Option<Arc<dyn TransportFactory>>,
        build: BuildCloudflare,
        tokens: Box<dyn TokenSlot>,
        environment: Option<(String, String)>,
    ) -> Self {
        let environment = environment
            .map(|(url, token)| (normalize_url(&url), token.trim().to_owned()))
            .filter(|(url, token)| !url.is_empty() && !token.is_empty());
        let service = if icloud.is_some() {
            SyncService::ICloud
        } else {
            SyncService::Cloudflare
        };
        Self {
            icloud,
            cloudflare: Cloudflare::Own {
                build,
                tokens,
                environment,
            },
            chosen: Mutex::new(Chosen {
                service,
                url: String::new(),
            }),
        }
    }

    /// Takes up the choice and address saved in this database. A saved choice this build cannot
    /// use (iCloud, in a database brought over from a Mac) falls back to what it can.
    pub fn load(&self, store: &Store) {
        let saved: Option<SyncService> = store.setting(SERVICE_KEY);
        let url: Option<String> = store.setting(CLOUDFLARE_URL_KEY);
        let mut chosen = lock(&self.chosen);
        if let Some(service) = saved.filter(|service| self.offered().contains(service)) {
            chosen.service = service;
        }
        chosen.url = url.unwrap_or_default();
    }

    pub fn offered(&self) -> Vec<SyncService> {
        let mut offered = Vec::new();
        if self.icloud.is_some() {
            offered.push(SyncService::ICloud);
        }
        offered.push(SyncService::Cloudflare);
        offered
    }

    pub fn chosen(&self) -> SyncService {
        lock(&self.chosen).service
    }

    pub fn view(&self) -> ServiceView {
        let chosen = lock(&self.chosen);
        let cloudflare = match &self.cloudflare {
            Cloudflare::Fixed(_) => None,
            Cloudflare::Own {
                tokens,
                environment,
                ..
            } => Some(match environment {
                Some((url, _)) => CloudflareView {
                    url: url.clone(),
                    token_saved: true,
                    from_environment: true,
                },
                None => CloudflareView {
                    url: chosen.url.clone(),
                    token_saved: tokens.is_saved(),
                    from_environment: false,
                },
            }),
        };
        ServiceView {
            chosen: chosen.service,
            offered: self.offered(),
            cloudflare,
            problem: None,
        }
    }

    /// Syncs through `service` from now on. Returns whether that changes where sync connects, in
    /// which case the caller forgets the old service's account and position.
    pub fn choose(&self, store: &Store, service: SyncService) -> Result<bool, String> {
        if !self.offered().contains(&service) {
            return Err(tr!("This build of DegenView can't sync with iCloud.").to_owned());
        }
        store
            .set_setting(SERVICE_KEY, &service)
            .map_err(|error| error.to_string())?;
        let mut chosen = lock(&self.chosen);
        let changed = chosen.service != service;
        chosen.service = service;
        Ok(changed)
    }

    /// Saves the Cloudflare server's address and, when one was typed, its token. Returns whether
    /// the address changed while Cloudflare is the chosen service, so sync would reach another
    /// server.
    pub fn set_cloudflare(
        &self,
        store: &Store,
        url: &str,
        token: Option<&str>,
    ) -> Result<bool, String> {
        let Cloudflare::Own {
            tokens,
            environment,
            ..
        } = &self.cloudflare
        else {
            return Ok(false);
        };
        if environment.is_some() {
            return Ok(false);
        }
        let url = normalize_url(url);
        if !url.is_empty() && !valid_url(&url) {
            return Err(tr!(
                "Enter the server's address, such as https://degenview.example.workers.dev."
            )
            .to_owned());
        }
        if let Some(token) = token.filter(|token| !token.trim().is_empty()) {
            tokens.save(token)?;
        }
        store
            .set_setting(CLOUDFLARE_URL_KEY, &url)
            .map_err(|error| error.to_string())?;
        let mut chosen = lock(&self.chosen);
        let changed = chosen.url != url && chosen.service == SyncService::Cloudflare;
        chosen.url = url;
        Ok(changed)
    }

    fn cloudflare_factory(&self) -> Result<Arc<dyn TransportFactory>, String> {
        match &self.cloudflare {
            Cloudflare::Fixed(factory) => Ok(factory.clone()),
            Cloudflare::Own {
                build,
                tokens,
                environment,
            } => {
                let (url, token) = match environment {
                    Some((url, token)) => (url.clone(), token.clone()),
                    None => {
                        let url = lock(&self.chosen).url.clone();
                        if url.is_empty() {
                            return Err(not_set_up());
                        }
                        (url, tokens.read().ok_or_else(not_set_up)?)
                    }
                };
                Ok(build(url, token))
            }
        }
    }
}

fn not_set_up() -> String {
    tr!("Enter your Cloudflare sync server's address and token above to sync.").to_owned()
}

impl TransportFactory for ServiceSwitch {
    fn environment(&self) -> Result<String, String> {
        match self.chosen() {
            SyncService::ICloud => match &self.icloud {
                Some(factory) => factory.environment(),
                None => Err(tr!("This build of DegenView can't sync with iCloud.").to_owned()),
            },
            SyncService::Cloudflare => match &self.cloudflare {
                Cloudflare::Fixed(factory) => factory.environment(),
                Cloudflare::Own {
                    tokens,
                    environment,
                    ..
                } => {
                    // Checked without reading the token, so drawing the page never prompts.
                    let ready = environment.is_some()
                        || (!lock(&self.chosen).url.is_empty() && tokens.is_saved());
                    if ready {
                        Ok("D1".to_owned())
                    } else {
                        Err(not_set_up())
                    }
                }
            },
        }
    }

    fn create(&self, events: EventSink) -> Box<dyn SyncTransport + Send> {
        let factory = match self.chosen() {
            SyncService::ICloud => self.icloud.clone().ok_or_else(not_set_up),
            SyncService::Cloudflare => self.cloudflare_factory(),
        };
        match factory {
            Ok(factory) => factory.create(events),
            // Sync only starts once `environment` said it can; this is a token that vanished from
            // the secure storage since. The engine hears nothing and the page shows it waiting.
            Err(_) => Box::new(Nowhere),
        }
    }

    fn as_services(&self) -> Option<&ServiceSwitch> {
        Some(self)
    }
}

/// A transport that goes nowhere, for a service that could not be reached at all.
struct Nowhere;

impl SyncTransport for Nowhere {
    fn send(&mut self, _command: super::TransportCommand) {}

    fn server_modified(&self, _system_fields: &[u8]) -> Option<i64> {
        None
    }
}

/// The Worker's origin as typed: spaces and a trailing slash dropped, `https://` added when no
/// scheme was given.
pub fn normalize_url(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() {
        return String::new();
    }
    if url.starts_with("https://") || url.starts_with("http://") {
        url.to_owned()
    } else {
        format!("https://{url}")
    }
}

fn valid_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|host| {
        !host.is_empty() && !host.contains(char::is_whitespace) && !host.contains('?')
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Memory(Mutex<Option<String>>);

    impl TokenSlot for Arc<Memory> {
        fn read(&self) -> Option<String> {
            lock(&self.0).clone()
        }
        fn save(&self, token: &str) -> Result<(), String> {
            *lock(&self.0) = Some(token.trim().to_owned());
            Ok(())
        }
        fn is_saved(&self) -> bool {
            lock(&self.0).is_some()
        }
    }

    struct Named(&'static str);

    impl TransportFactory for Named {
        fn environment(&self) -> Result<String, String> {
            Ok(self.0.to_owned())
        }
        fn create(&self, _events: EventSink) -> Box<dyn SyncTransport + Send> {
            Box::new(Nowhere)
        }
    }

    fn switch(
        icloud: bool,
        environment: Option<(&str, &str)>,
    ) -> (
        ServiceSwitch,
        Arc<Memory>,
        Arc<Mutex<Vec<(String, String)>>>,
    ) {
        let tokens = Arc::new(Memory::default());
        let built = Arc::new(Mutex::new(Vec::new()));
        let record = built.clone();
        let switch = ServiceSwitch::configurable(
            icloud.then(|| Arc::new(Named("Production")) as Arc<dyn TransportFactory>),
            Box::new(move |url, token| {
                lock(&record).push((url, token));
                Arc::new(Named("D1")) as Arc<dyn TransportFactory>
            }),
            Box::new(tokens.clone()),
            environment.map(|(url, token)| (url.to_owned(), token.to_owned())),
        );
        (switch, tokens, built)
    }

    fn sink() -> EventSink {
        Arc::new(|_| {})
    }

    #[test]
    fn a_mac_with_icloud_starts_on_icloud_and_others_on_cloudflare() {
        let (mac, _, _) = switch(true, None);
        assert_eq!(mac.chosen(), SyncService::ICloud);
        assert_eq!(
            mac.offered(),
            vec![SyncService::ICloud, SyncService::Cloudflare]
        );
        assert_eq!(mac.environment().as_deref(), Ok("Production"));

        let (windows, _, _) = switch(false, None);
        assert_eq!(windows.chosen(), SyncService::Cloudflare);
        assert_eq!(windows.offered(), vec![SyncService::Cloudflare]);
        assert!(windows.environment().is_err(), "no server set up yet");
    }

    #[test]
    fn cloudflare_is_ready_once_the_address_and_token_are_saved() {
        let store = Store::open_in_memory().unwrap();
        let (switch, tokens, built) = switch(true, None);
        assert_eq!(switch.choose(&store, SyncService::Cloudflare), Ok(true));
        assert!(switch.environment().is_err());

        assert_eq!(
            switch.set_cloudflare(&store, " my-worker.workers.dev/ ", Some(" secret ")),
            Ok(true)
        );
        assert_eq!(switch.environment().as_deref(), Ok("D1"));
        assert_eq!(tokens.read().as_deref(), Some("secret"));
        let view = switch.view();
        let cloudflare = view.cloudflare.unwrap();
        assert_eq!(cloudflare.url, "https://my-worker.workers.dev");
        assert!(cloudflare.token_saved);

        let _ = switch.create(sink());
        assert_eq!(
            lock(&built).as_slice(),
            &[(
                "https://my-worker.workers.dev".to_owned(),
                "secret".to_owned()
            )]
        );

        // The same address again changes nothing; no token typed keeps the saved one.
        assert_eq!(
            switch.set_cloudflare(&store, "https://my-worker.workers.dev", None),
            Ok(false)
        );
        assert_eq!(tokens.read().as_deref(), Some("secret"));
    }

    #[test]
    fn the_choice_and_address_come_back_from_the_database() {
        let store = Store::open_in_memory().unwrap();
        let (first, _, _) = switch(true, None);
        first.choose(&store, SyncService::Cloudflare).unwrap();
        first
            .set_cloudflare(&store, "https://a.example", None)
            .unwrap();

        let (again, _, _) = switch(true, None);
        again.load(&store);
        assert_eq!(again.chosen(), SyncService::Cloudflare);
        assert_eq!(again.view().cloudflare.unwrap().url, "https://a.example");

        // Brought over to a build without iCloud, a saved iCloud choice falls back to Cloudflare.
        first.choose(&store, SyncService::ICloud).unwrap();
        let (windows, _, _) = switch(false, None);
        windows.load(&store);
        assert_eq!(windows.chosen(), SyncService::Cloudflare);
    }

    #[test]
    fn the_environment_names_the_server_for_the_session() {
        let store = Store::open_in_memory().unwrap();
        let (switch, tokens, built) = switch(false, Some(("https://env.example/", "t0k")));
        assert_eq!(switch.environment().as_deref(), Ok("D1"));
        let view = switch.view().cloudflare.unwrap();
        assert!(view.from_environment);
        assert_eq!(view.url, "https://env.example");
        // The form is not offered, and saving does nothing.
        assert_eq!(
            switch.set_cloudflare(&store, "https://other.example", Some("x")),
            Ok(false)
        );
        assert!(!tokens.is_saved());
        let _ = switch.create(sink());
        assert_eq!(
            lock(&built).as_slice(),
            &[("https://env.example".to_owned(), "t0k".to_owned())]
        );
    }

    #[test]
    fn a_bad_address_is_refused_and_icloud_cannot_be_chosen_where_missing() {
        let store = Store::open_in_memory().unwrap();
        let (switch, _, _) = switch(false, None);
        assert!(
            switch
                .set_cloudflare(&store, "https://has space.example", None)
                .is_err()
        );
        assert!(switch.choose(&store, SyncService::ICloud).is_err());
    }

    #[test]
    fn the_token_is_read_only_when_sync_starts_with_cloudflare() {
        struct Counting(AtomicUsize);
        impl TokenSlot for Arc<Counting> {
            fn read(&self) -> Option<String> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Some("t".into())
            }
            fn save(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn is_saved(&self) -> bool {
                true
            }
        }
        let reads = Arc::new(Counting(AtomicUsize::new(0)));
        let switch = ServiceSwitch::configurable(
            Some(Arc::new(Named("Production"))),
            Box::new(|_, _| Arc::new(Named("D1")) as Arc<dyn TransportFactory>),
            Box::new(reads.clone()),
            None,
        );
        let _ = switch.view();
        let _ = switch.environment();
        let _ = switch.create(sink());
        assert_eq!(reads.0.load(Ordering::Relaxed), 0, "iCloud never reads it");
    }

    #[test]
    fn the_browser_build_offers_its_own_site_only() {
        let switch = ServiceSwitch::fixed_cloudflare(Arc::new(Named("D1")));
        assert_eq!(switch.offered(), vec![SyncService::Cloudflare]);
        assert_eq!(switch.environment().as_deref(), Ok("D1"));
        assert_eq!(switch.view().cloudflare, None);
    }
}
