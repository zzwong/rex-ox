//! One user-initiated check of the release listing. Offers live only in About.
//!
//! The check reads public release metadata. It downloads no package and runs
//! no script; the installer checks the release it installs.

use std::time::{Duration, Instant};

use super::listing;

const OFFER_LIFETIME: Duration = Duration::from_secs(5 * 60);
const RUNNING_VERSION: &str = env!("CARGO_PKG_VERSION");
const EXPIRED: &str = "This check has expired. Check again for a newer release.";
const UNAVAILABLE: &str = "Couldn't check for updates. Check your connection and try again.";
const CURRENT: &str = "You have the current version.";

pub(crate) enum Outcome {
    Available { version: String, expires: Instant },
    Message(String),
}

impl Outcome {
    pub(crate) fn expires_at(&self) -> Option<Instant> {
        match self {
            Self::Available { expires, .. } => Some(*expires),
            Self::Message(_) => None,
        }
    }

    pub(crate) fn expired() -> Self {
        Self::text(EXPIRED)
    }

    pub(crate) fn text(message: &'static str) -> Self {
        Self::Message(message.into())
    }

    /// The offered version, while the offer stands.
    pub(crate) fn offered(&self, now: Instant) -> Option<&str> {
        match self {
            Self::Available { version, expires } if now < *expires => Some(version),
            _ => None,
        }
    }

    /// The standing offer as About's card heads it: the offered version,
    /// then the running one.
    pub(crate) fn headline(&self, now: Instant) -> Option<(String, String)> {
        self.offered(now)
            .map(|version| (format!("Version {version} is available"), format!("You're running {RUNNING_VERSION}.")))
    }

    pub(crate) fn current(&self) -> bool {
        matches!(self, Self::Message(message) if message == CURRENT)
    }

    pub(crate) fn failed(&self) -> bool {
        matches!(self, Self::Message(message) if message == UNAVAILABLE)
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::Available { version, .. } if self.offered(Instant::now()).is_some() => {
                format!("You're running {RUNNING_VERSION}. Version {version} is available.")
            }
            Self::Available { .. } => EXPIRED.into(),
            Self::Message(message) => message.clone(),
        }
    }

    /// An offer of `version` that expires after `lifetime`.
    #[cfg(test)]
    pub(crate) fn fixture_offer(version: &str, lifetime: Duration) -> Self {
        Self::Available { version: version.into(), expires: Instant::now() + lifetime }
    }
}

#[cfg(test)]
thread_local! {
    /// What `check` answers in tests, which never reach GitHub.
    pub(crate) static FIXTURE: std::cell::Cell<Option<fn() -> Outcome>> = const { std::cell::Cell::new(None) };
}

/// The check, to run off the main thread, where it blocks until the listing
/// answers or its deadline passes. Tests answer on the thread that asked.
pub(crate) fn check() -> impl FnOnce() -> Outcome + Send {
    #[cfg(test)]
    {
        let outcome = FIXTURE.get().map_or_else(|| Outcome::text(UNAVAILABLE), |fixture| fixture());
        move || outcome
    }
    #[cfg(not(test))]
    || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return Outcome::text(UNAVAILABLE);
        };
        outcome(runtime.block_on(listing::latest(RUNNING_VERSION, || true)))
    }
}

fn outcome(reply: listing::Reply) -> Outcome {
    match reply {
        Ok(Some(release)) => Outcome::Available { version: release.version, expires: Instant::now() + OFFER_LIFETIME },
        Ok(None) => Outcome::text(CURRENT),
        Err(_) => Outcome::text(UNAVAILABLE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_offers_a_newer_version_for_a_while() {
        let release = listing::Release { version: "99.0.1".into(), url: String::new() };
        let offer = outcome(Ok(Some(release)));
        assert_eq!(offer.offered(Instant::now()), Some("99.0.1"));
        assert_eq!(offer.message(), format!("You're running {RUNNING_VERSION}. Version 99.0.1 is available."));
        assert_eq!(offer.offered(Instant::now() + OFFER_LIFETIME), None);
        assert_eq!(outcome(Ok(None)).message(), "You have the current version.");
        assert_eq!(outcome(Err(listing::Error::Unavailable)).message(), UNAVAILABLE);
        assert!(outcome(Ok(None)).current() && outcome(Err(listing::Error::Unavailable)).failed());
        let (title, detail) = offer.headline(Instant::now()).unwrap();
        assert_eq!(
            (title.as_str(), detail),
            ("Version 99.0.1 is available", format!("You're running {RUNNING_VERSION}."))
        );
    }
}
