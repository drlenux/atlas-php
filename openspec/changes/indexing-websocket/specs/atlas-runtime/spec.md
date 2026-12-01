# atlas-runtime — live indexing WebSocket

## ADDED Requirements

### Requirement: Live indexing status over WebSocket
The system SHALL expose `GET /api/indexing/ws` for reviewer clients, authenticated with the
reviewer Bearer token or the `token` query parameter, and SHALL push JSON
`ProgressSnapshot` frames on connect, on progress changes, and at least once per second while
connected so elapsed/ETA stay current. `GET /api/indexing` SHALL remain available.

#### Scenario: Reviewer opens the live feed
- **WHEN** a client upgrades to WebSocket on `/api/indexing/ws` with a valid reviewer token
- **THEN** the first text frame is the current indexing snapshot and subsequent frames reflect
  progress updates without client polling

#### Scenario: Agent token is rejected
- **WHEN** a client connects to `/api/indexing/ws` with the agent token or without credentials
- **THEN** the upgrade is rejected with 401

### Requirement: Review UI consumes the live feed
The shipped web interface SHALL prefer the WebSocket feed for the indexing card, fall back to
HTTP polling if the socket fails, and SHALL show live/poll/offline state plus stage labels for
Yii2 and checkpoint details.

#### Scenario: Socket drops mid-run
- **WHEN** the WebSocket closes unexpectedly after authentication
- **THEN** the UI switches to HTTP polling and attempts to reopen the socket with backoff
