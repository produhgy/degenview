//! PostgreSQL in the browser build: a page cannot open a TCP connection, so every query is refused
//! with a reason the import shows. The native module is `postgres.rs`.

use super::Table;
use crate::service::custom::import::{Gate, ImportError};
use degenview_data::database::DatabaseSettings;

pub(super) fn run(
    _settings: &DatabaseSettings,
    _sql: &str,
    _password: Option<&str>,
    _gate: &Gate,
    _most: usize,
) -> Result<Table, ImportError> {
    Err(ImportError::Network(
        "PostgreSQL sources need the desktop app: a browser cannot connect to a database server"
            .to_owned(),
    ))
}
