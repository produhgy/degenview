//! `ports::gateway` in the browser build. Trader Workstation is reached through a raw socket on the
//! user's own network, which a page cannot open: every question is answered as when the program is
//! not running.

mod config;

pub use config::{Connection, KEY as CONNECTION_KEY};

use degenview_market::ports::gateway::{
    Bar, BarsRequest, Error, Gateway, OptionMark, Price, Share,
};

/// Makes `connection` the one the gateway reaches the program by. Returns whether it changed.
pub fn configure(connection: Connection) -> bool {
    config::set(connection)
}

#[derive(Default)]
pub struct TwsGateway;

fn absent<T>() -> Result<T, Error> {
    Err(Error::NotRunning(config::current().host().to_owned()))
}

impl Gateway for TwsGateway {
    fn check(&self) -> Result<(), Error> {
        absent()
    }

    fn bars(&self, _: &BarsRequest<'_>) -> Result<Vec<Bar>, Error> {
        absent()
    }

    fn search(&self, _: &str) -> Result<Vec<Share>, Error> {
        absent()
    }

    fn prices(&self, _: &[&str]) -> Result<Vec<Price>, Error> {
        absent()
    }

    fn option_expiries(&self, _: &str) -> Result<Vec<i64>, Error> {
        absent()
    }

    fn option_contracts(&self, _: &str, _: i64) -> Result<Vec<String>, Error> {
        absent()
    }

    fn option_marks(&self, _: &[&str]) -> Result<Vec<OptionMark>, Error> {
        absent()
    }
}
