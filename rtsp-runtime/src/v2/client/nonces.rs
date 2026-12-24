//! The answers to the server's challenges, one per Digest realm and nonce.
//!
//! The nonce count has to grow with every request that uses a nonce (RFC 7616 §3.4). Several requests
//! of a pipeline are challenged with one nonce, and an older one may come back after a newer, so an
//! authenticator is kept for as long as its nonce may.

use broadcast_auth::{Authenticator, Scheme, parse_challenges};

#[derive(Debug, Default)]
pub(super) struct Authenticators {
    /// By the nonces of the challenge, the one in use last.
    known: Vec<(Vec<Key>, Authenticator)>,
}

/// The realm and the nonce of a Digest challenge: a nonce is only the server's to count within its realm.
type Key = (Option<String>, String);

fn nonces(challenge: &str, max_challenges: usize) -> Vec<Key> {
    const NONCE: &str = "nonce";
    parse_challenges(&[challenge], max_challenges)
        .challenges
        .into_iter()
        .filter(|challenge| challenge.scheme == Scheme::Digest)
        .flat_map(|challenge| {
            let realm = challenge.realm;
            challenge
                .other_params
                .into_iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case(NONCE))
                .map(move |(_, nonce)| (realm.clone(), nonce))
        })
        .collect()
}

impl Authenticators {
    pub(super) fn clear(&mut self) {
        self.known.clear();
    }

    pub(super) fn current(&mut self) -> Option<&mut Authenticator> {
        self.known
            .last_mut()
            .map(|(_, authenticator)| authenticator)
    }

    /// Uses `fresh`, which answers `challenge`, unless its realm and nonce are in use already: that one goes on
    /// counting. At most `max_challenges` are kept.
    pub(super) fn adopt(&mut self, challenge: &str, fresh: Authenticator, max_challenges: usize) {
        let nonces = nonces(challenge, max_challenges);
        let place = self.known.iter().position(|(known, _)| *known == nonces);
        let authenticator = match place.map(|place| self.known.remove(place)) {
            Some((_, counting)) if !nonces.is_empty() => counting,
            _ => fresh,
        };
        self.known.push((nonces, authenticator));
        if self.known.len() > max_challenges {
            self.known.remove(0);
        }
    }
}
