# Spaces (Bloom profiles)

A space is a named set of saved accounts that Bloom shows together. With one account it is that
account; with several it browses them side by side, and each title says where it comes from. Spaces
belong to Bloom. They have nothing to do with the profiles of a Silo or Jellyfin server.

The code is in `crates/bloom-profiles`. The settings file calls spaces "Bloom profiles"; the
interface and the code say "space", because "profile" already means a server's, mpv's or Seerr's.

## Terms

| Term | Meaning |
| --- | --- |
| Connection | One server, account and server profile with its saved sign-in (`ServerConnection`). The interface says "saved account". |
| Space | A named, ordered set of connections (`Space`) |
| Source | One connection's place in a space (`Member`) |
| Primary source | The one that is signed in to first and gives Home its artwork |
| Single, merged | A space with one source, or with several (`SpaceMode`) |
| Live session | The one connection `Auth` is signed in to. The history, devices and the calendar are about it. |

## Rules for identity

- One physical server may appear as several connections, one for each account. Never compare by
  server ID or address alone.
- A connection is at most once in a space, so that a `MediaRef` stays unambiguous.
- A source's `member_id` never enters a `MediaRef`, a cache key or a request. The same title must
  have one identity in every space.
- The settings hold only space fields and connection IDs here: no address, account or credential.

## Settings

Spaces are stored in `app.json` under `settings.bloom_profiles`:

```json
{
  "version": 1,
  "active_profile_id": "…",
  "items": [
    {
      "id": "…",
      "name": "Living room",
      "mode": "merged",
      "members": [
        {
          "member_id": "…",
          "connection_id": "…",
          "enabled": true,
          "priority": 0,
          "label_override": "optional",
          "hidden_library_ids": ["optional"],
          "search_hidden_library_ids": ["optional"]
        }
      ],
      "default_member_id": "…",
      "created_at": "2026-07-21T18:00:00Z",
      "updated_at": "2026-07-21T18:00:00Z"
    }
  ]
}
```

`enabled` is "shown" in the interface. The order of `members` counts; `priority` repeats it.

Settings from before there were spaces get one space, with the active connection or the only one.
Other saved accounts are not put into it.

`Repository` is the only code that reads or writes this block. It repairs what it finds, when
loading and after every edit:

- Sources whose connection is gone and repeated ones go. A space without any source goes too.
- A single space keeps only its primary source.
- The primary source must be a shown one; otherwise the first shown source takes over.
- If the active space is missing, the first one becomes active.
- A space without a name is called "Space".

The file is written only when a repair changed something.

`Repository::generation` changes whenever the active space or its sources do. A `RequestContext`
keeps the number, and `is_current` tells whether an answer is still wanted.

## Switching

`Workspace` keeps the live session on a shown source of the active space.

- **Switching** signs in to the primary source, then tries the other shown ones in order. The
  session before stays until a new one is signed in. If none works, the space before comes back and
  Bloom says why. Nothing is deleted.
- **A profile or PIN that is still needed** opens the sign-in page. The switch is finished
  afterwards.
- **Adding an account** leaves the session without signing out. The new account joins the chosen
  space, which becomes merged, or gets a space of its own. Going back restores the session.
- **Signing in** from the sign-in page keeps the active space if it holds that account. Otherwise
  Bloom opens the first space that does, or creates one.
- **Signing out** ends the live session on the server and deletes its credentials. The account stays
  listed.
- **Removing an account** deletes its credentials and takes it out of every space. Its preferences
  stay, and return if it signs in again. If it was the live one, Bloom goes on in the active space
  or the next.

A title of a merged space is opened, played and changed on its own connection, whichever one is
live: callers use `LibraryService::of` and `PlaybackService::of` with the connection in the title's
`MediaRef`. The live session does not move for that. `Workspace::route`, which would move it, exists
but no screen uses it.

## Merged reads

`MergedCatalog` reads several sources at once: libraries, Continue Watching and Next Up, newest
titles, search for titles and for people. A single space does not use it.

- Each source uses its own session, credentials and renewal. `Auth::track` keeps those sessions
  loaded.
- Results are published as sources arrive, so a slow server does not hold up the others.
- A failed source only leaves out its own titles. Bloom says once which are missing. An error is
  shown only when every source failed.
- `SourceState` is `Loading`, `Ready`, `Failed` or `SignInRequired`. The last means the server
  refused the saved sign-in; a server that does not answer is only `Failed` and is asked again next
  time.
- A change of the space or its sources drops what is still on its way. Home and an open search are
  read again.
- Server rows such as Watch Tonight, recommendations and favorites are not merged; neither are the
  history, the calendar and taste seeding.

### Order

`crates/bloom-policy/src/merge.rs` holds the rules:

- Libraries: in the order of the sources, then as the server has them.
- Continue Watching and Next Up: the last played first.
- Search: by rank, one source after the other, as the relevance of two servers cannot be compared.

**The same title on two servers appears twice.** Each copy has its own watched state, and joining
them would mean guessing which one the viewer means.

A source is labelled "account · server", so that two people on one server can be told apart, unless
the viewer gave it a name. Cards show the label only in merged spaces.

## Library choices

For each source of a space the viewer chooses for each library: **Browse and search**, **Browse
only**, **Search only** or **Hidden**.

Both lists in the settings are exclusions. So a library that is new on the server is shown until
someone hides it. The choice belongs to the space: another space can show the same account's other
libraries.

- Hidden from browsing: gone from the navigation, Home's "Recently Added" rows, the titles for the
  hero and the Jellyfin history.
- Not searched: Bloom then searches the remaining libraries one by one and joins the results by rank
  (`crates/bloom-policy/src/search_scope.rs`).
- **Not affected**: Continue Watching, Next Up, Silo's own rows and history, the favorites row, the
  calendar and people. The servers do not say which library those titles are in.

Libraries that are neither movies nor series are never listed.

## UI

- The space button in the navigation bar lists the spaces, and leads to managing them, adding an
  account and signing out. The sign-in page offers **Open a saved space**.
- **Settings › Spaces** (`crates/bloom/src/screens/spaces.rs`) lists spaces and saved accounts. A
  space's page can switch to it, rename, move and delete it, and add an account. A source's menu can
  hide it, make it primary, choose its libraries, rename, move and remove it.
- There is no switch between single and merged. A second source makes a space merged. Removing all
  but one makes it single, and shows the one that is left.
- The last shown source cannot be hidden, and the last source cannot be removed. Delete the space
  instead; its accounts stay.
- Pages about one account say so. In a merged space, Upcoming names its source.

## Tests

`cargo test -p bloom-profiles` runs `crates/bloom-profiles/tests/spaces/`: the repository,
switching, merged reads, combined libraries and badges, against stand-in servers that accept only
their own connection's credentials. The merge rules have their tests in `crates/bloom-policy`.
[Manual validation](manual-validation.md) lists what needs real servers.
