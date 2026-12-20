# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- A finish screen: the client sends its deployment summary and log to the server, which shows them at a keyed URL
  and keeps them for up to 14 days.

## [0.1.0] - 2026-12-17

### Added

- File-backed deployment authoring, a Rust CLI, a browser UI and a local MCP server.
- PowerShell 7 simulation, deployment phases, driver selection and progress reporting.
- Locked builds, request diagnostics, graceful HTTP shutdown and automated checks.

### Fixed

- A catalog download no longer holds the share write lock. Its timeout is five minutes.
- The guided editor opens and saves existing sequences using the API's flat response.
- Best-effort progress and local group operations report failures.
