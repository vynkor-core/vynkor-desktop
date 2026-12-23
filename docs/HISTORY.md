# Chat history in vynkor-desktop

Voice turns and `ctl say` share one chat session per device: the app remembers the
`session_id` from the agent's `goal_start` reply and sends it with the next turn.

## `ctl history`

    vynkor-desktop ctl history list [--limit N] [--kind chat|voice] [--before CURSOR]
    vynkor-desktop ctl history show <id> [--last N]
    vynkor-desktop ctl history search <query...> [--limit N]
    vynkor-desktop ctl history delete <id>
    vynkor-desktop ctl history review [--review ID (--accept junk,compress [--exclude ID,...] | --dismiss)]

Times are printed in UTC. `list` ends with `more: --before <cursor>` when there are
more sessions.

## History review

From time to time the host prepares a review of sessions it proposes to clean up: group
`junk` (low-value voice sessions, deleted) and `compress` (old unused sessions, reduced to
their summary). When one is ready the app raises a desktop notification, `History review
ready` ("Run: vynkor-desktop ctl history review"), once per review: the client remembers
the review id in its copy, the host role in memory (so it may repeat after a restart).

- `ctl history review` prints each group as `key (action): N sessions` with up to ten
  sessions (`id  date  title`) and `… and K more`; `No history review pending.` if none.
- Acting needs `--review <id>`, the id `ctl history review` printed (`Review <id>`, with
  ready-made `Apply:` / `Decline:` lines). The id is sent to the host, so a review that
  was replaced in the meantime is never applied unseen: it fails with `review changed; run
  'vynkor-desktop ctl history review' again` and nothing happens.
- `--review ID --accept junk,compress` carries out the named groups (`--exclude` keeps single
  sessions) and prints `Deleted D, summarized S, skipped K.`. Sessions that were pinned or
  used since the review was made are skipped. A group key the review does not have fails
  before the host is called, naming the valid keys.
- `--review ID --dismiss` declines the review: `Review dismissed.`
- Both need the host; without a connection they fail at once with `host unreachable`.
  A host whose `chats` is too old for reviews raises no notification.

A session the host reduced to its summary (`tier = summary`) loses its turns in the local
copy too; `show` prints its summary and `0 turns`.

## Roles and the local copy

- **Host role**: reads go straight to the local `chats` plugin. No copy is kept.
- **Client role**: the app keeps a SQLite copy of the host's history in
  `<data_dir>/desktop/chats.db`, filled through `chat_sync` (on bridge connect, after each
  turn, every 5 minutes). Each page is applied in one transaction together with its `rev`.
  If the host answers `reset`, the copy is wiped and synced from scratch.

## Offline behaviour (client role)

- `list` / `show` refresh the copy first (at most 2 s). If the host cannot be reached
  they answer from the copy and print `(offline)` first.
- `search` asks the host; without a connection it falls back to a substring match over
  the copy (`(offline)`).
- `delete` needs the host. There is no offline queue: without a connection it fails with
  `host not connected`.

## Privacy and robustness

- `<data_dir>/desktop` is created 0700 and `chats.db` (with `-wal`/`-shm`) is 0600.
- The copy is a cache. A file that cannot be opened, or that a newer version wrote, is
  moved to `chats.db.bad-<timestamp>` and recreated; if even that fails the app runs
  without a copy and `ctl history` says so.
- Text printed by `ctl history` has control and Unicode format characters replaced with
  `?`; multi-line turn text is indented so it cannot imitate another line.
- Deleting a session also makes the next voice or `ctl say` turn start a new one.
