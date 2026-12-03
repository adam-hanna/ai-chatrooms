//! The bus MCP server: it serves the bus tools to agents (PRD 5, "Components";
//! PRD 9).
//!
//! It binds to `127.0.0.1` on a random port, with one URL for each member that
//! contains the member token. The sender of a message always comes from the
//! token. No tool accepts a sender name.
