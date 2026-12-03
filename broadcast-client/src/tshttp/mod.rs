pub(crate) mod client;
mod config;
pub mod events;
pub(crate) mod notices;
pub(crate) mod policy;

pub(crate) use client::TsHttpClient;
pub use config::Config as TsHttpConfig;
pub use config::ConfigError as TsHttpConfigError;
pub(crate) use events::Action;
pub(crate) use events::Event;
pub use events::StarveKind;
pub(crate) use policy::TsHttpPolicy;

#[cfg(test)]
mod tests;
