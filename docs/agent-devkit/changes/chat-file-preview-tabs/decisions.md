# Decisions

### D1 - Terminal file links

Question: Should clicking a `file://` link printed in terminal output open the file in Goko?
Decision: Local `file:///` links in terminal output open the same read-only preview tab as chat links; web URLs and path-with-line terminal links keep their existing behavior.
Impact: Extend the open preview change to terminal link detection and click routing, with the same registered-checkout validation and tests.
Confirmed by user: 2026-11-29
