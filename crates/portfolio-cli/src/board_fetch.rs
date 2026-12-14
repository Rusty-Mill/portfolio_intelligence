//! `board-directory-fetch OUTPUT_JSON` (#1718, D168): one operator-run read of the Mill Board project
//! list, saved as the file the workbench `directory` source reads. The URL comes from `MILL_BOARD_URL`
//! and the token from `MILL_BOARD_TOKEN`; neither is stored, printed or put in argv. Nothing is written
//! unless the answer parses as a board project list, so a failed run keeps the previous file.
use crate::live::transport;
use portfolio_adapters::board_http::{BoardHttp, BoardToken, BoardTransport};
use portfolio_domain::Result;
use serde_json::{json, Value};
use std::path::Path;

/// Environment variables the board read takes. Not forwarded to curl (its environment is cleared).
const URL_ENV: &str = "MILL_BOARD_URL";
const TOKEN_ENV: &str = "MILL_BOARD_TOKEN";

pub fn run(output: &Path, write: impl Fn(&Path, &[u8]) -> Result<()>) -> Result<Value> {
    fetch_with(output, transport(), write)
}

fn fetch_with(
    output: &Path,
    transport: impl BoardTransport,
    write: impl Fn(&Path, &[u8]) -> Result<()>,
) -> Result<Value> {
    let url =
        std::env::var(URL_ENV).map_err(|_| format!("environment variable {URL_ENV} is not set"))?;
    let token = std::env::var(TOKEN_ENV)
        .map_err(|_| format!("environment variable {TOKEN_ENV} is not set"))?;
    let board = BoardHttp::new(&url, BoardToken::new(token).map_err(|e| e.0)?, transport)
        .map_err(|e| e.0)?;
    let body = board.fetch().map_err(|e| e.0)?;
    write(output, &body)?;
    Ok(json!({"schema_version": 1, "output": output, "bytes": body.len()}))
}
