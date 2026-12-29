# Orb Codex

Orb Codex packages the Pip background runner and its existing Codex protocol for Orb's SSH-connected Linux hosts. It shares Pip's per-user service, Unix socket and SQLite history. Orb uses an existing Pip installation when available.

Install Orb Codex from a host's Projects section. The host needs Python 3, a Node.js runtime with `node:sqlite`, a configured Codex CLI and a working systemd user session. The installer only writes missing runner assets and starts the user service. It keeps existing code, SQLite files and Codex credentials in place. The host's user service controls how long the runner survives a host logout or reboot.

The socket is local to the host and runs as the SSH user. The runner receives Codex output directly and keeps queued turns after Orb disconnects. An Orb chat needs Full access and a selected desktop to invoke Pip's desktop tools. Orb can show the viewer while the app is open.
