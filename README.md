# uta

[简体中文](https://docs.rs/crate/uta/latest/source/README.zh-CN.md)

A command-line music search / download tool written in Rust, supporting **QQ Music** and **NetEase Cloud Music**.
It ships as a **single static executable** — no Python or other runtime required (ffmpeg is only needed for the optional `uta convert`) — and prefers lossless audio.

The logic is ported from `QQMusicClient` / `NeteaseMusicClient` in [musicdl](https://github.com/CharlesPikachu/musicdl),
keeping only the "fast lossless" path.

> ⚠️ For learning and research only. The original project is licensed under PolyForm Noncommercial 1.0.0;
> as a derivative work, this project is likewise **not for commercial use**. Please obtain paid content through official channels.

## Install

- **From crates.io**: `cargo install uta`
- **Prebuilt binaries**: each release also builds Linux x86_64 (fully static musl), macOS (Apple Silicon)
  and Windows x64 archives; they are attached to the project's GitHub Releases (the repository is currently private).

Then create a config file (see [Configuration](#configuration)) — without third-party endpoints you usually won't get lossless audio.

Shell completion (bash / zsh / fish / powershell / elvish):

```bash
uta completions zsh > ~/.zfunc/_uta          # zsh: make sure ~/.zfunc is in $fpath before compinit
uta completions bash > ~/.local/share/bash-completion/completions/uta
uta completions fish > ~/.config/fish/completions/uta.fish
uta completions powershell >> $PROFILE       # PowerShell
```

## Usage

```bash
uta search "十一月的萧邦"            # search → table → arrow keys / space to multi-select → download
uta search "晴天" -n 20 --lossless   # take 20 results, keep lossless only
uta search "夜曲" --json             # print search results as JSON, non-interactive
uta search "晴天" -n 20 --page 3     # results 41–60 (per source); in the picker, "▶ load next page" appends more
uta search "晴天" -q sq              # cap quality: master|atmos|hires|sq|hq|std (default master, often 150–200MB per track)
uta get <id|link>...                 # download by song id or song link (QQ songmid / songid, NetEase id)
uta get <id> -o ~/Music -J 2         # output directory (default: current dir) and download concurrency (default 4)
uta get "晴天 - 周杰伦" "夜曲"         # "title - artist" also works: searched, downloaded only if title and artist match
uta get -i list.txt                  # read from a file (- for stdin): one id / link / "title - artist" per line, # for comments
uta album "十一月的萧邦"              # search albums → pick one → download to <output>/<artist> - <album>/ (numbered files, plus cover.jpg)
uta album <album link> | --mid <id>  # specify the album directly; -y skips selection (first match for keywords)
uta album --mid <id> --fill ~/Music/"artist - album"   # fill in a local album folder: only download tracks not already there
uta artist "周杰伦"                  # artist → album list (release date / type / track count) → multi-select → one folder per album
uta artist "周杰伦" -t studio,ep     # only studio albums and EPs (studio|ep|single|live|other); --order hot sorts by popularity
uta artist <artist link> | --mid <id> # specify the artist directly; --json prints the album list; -y downloads every listed album
uta artist "周杰伦" --top 30          # the artist's 30 most popular songs instead (default 50; NetEase max 50) → <artist> - 热门歌曲/
uta playlist <playlist link or id>   # download a whole playlist to <output>/<playlist name>/ (all selected by default; -y skips selection)
uta playlist "周杰伦"                # search playlists by keyword → pick one → download (-y takes the first match; --json prints the matches)
uta chart                            # list charts → pick one → download to <output>/<source> - <chart name>/
uta chart 热歌榜 -n 50 -y             # pick a chart by (partial) name or id; -s 163 for NetEase charts
uta user <profile link or user id>   # a user's public playlists → multi-select → one folder per playlist
uta tag ~/Music                      # fill in tags / cover / lyrics / .lrc for existing files (--dry-run shows matches only)
uta upgrade ~/Music                  # upgrade mp3 / m4a / ogg to lossless in place (new extension); originals go to .uta-replaced/
uta sync                             # sync the playlists / charts / albums / artist top songs / user playlists listed in [[sync]]
uta dupes ~/Music                    # find duplicate songs offline and mark the version to keep (--clean moves the rest to .uta-duplicates/)
uta organize ~/Music --dry-run       # offline: sort files into <artist> - <album>/ subfolders by their ALBUM tag; preview first
uta convert ~/Music -t alac          # offline: convert with an external ffmpeg (flac / alac / mp3-320 … / aac-256); originals go to .uta-converted/
uta --proxy socks5h://127.0.0.1:1080 search "晴天"   # use a proxy (or set [network] proxy in the config)
uta playlist <playlist> --report r.json   # write a JSON summary of the downloads when done (- for stdout)
```

### File names and download archive

```bash
uta search "晴天" --name "{artist}/{album}/{title}"   # file name template; / makes subdirectories
uta playlist <playlist> --archive ~/.local/share/uta/archive.txt   # skip songs downloaded before
```

- Template fields: `{title}` `{artist}` `{album}` `{track}` `{track:02}` (zero-padded) `{disc}` `{id}` `{source}`;
  an empty field is dropped together with the separators around it. Defaults: `{title} - {artist}` for single songs,
  `{track:02}. {title} - {artist}` for album / artist downloads. `--name` overrides both; the config file can set them
  separately with `[defaults] name` / `album_name`.
- The archive holds one `qq <id>` / `netease <id>` per line, added after each successful download (or when the file already
  exists); archived songs are skipped even if their files were renamed or moved. Enable it permanently with
  `[defaults] archive = "~/..."`, disable it for one run with `--no-archive`; `--json` ignores it.

### Sources

```bash
uta search "田馥甄" -s netease        # NetEase Cloud Music (-s qq|netease|migu, "163" is an alias for netease; default qq)
uta search "十一月的萧邦" -s migu      # Migu Music: search and download only, MP3 320k at most
uta get 'https://music.163.com/#/song?id=1481929839' <QQ link>   # links are recognized automatically and can be mixed
uta search "田馥甄" -s qq,163         # merged search: -n results from each source, interleaved;
                                     # the same song found on both is kept once, in the better quality (--no-merge lists all)
uta doctor [-s qq,163]               # check search, lyrics and every download endpoint (run this first if downloads fail)
```

`-s` works for `search`, `get`, `album`, `artist`, `playlist`, `chart` and `user`; only `search` accepts multiple sources
(`tag` and `doctor` also take several, tried in order).

**Migu** (`-s migu`) supports `search` and `get` only (song ids from search results look like `600902000006889222_60054701958`;
`get "歌名 - 歌手"` works too). It uses the official H5 endpoint without login, which tops out at MP3 320k: `--lossless` drops
every Migu result, and Migu takes no part in cross-source fallback.

**Cross-source fallback**: when a track can't be resolved on its own source (e.g. a greyed-out song in a QQ album),
uta searches the other source for the same song (same title and first artist, duration within 5s) and downloads that audio,
while keeping the original title / artist / album / track number / lyrics / cover. Such rows are marked `（补）` in the table
and carry `"fallback"` in JSON. Disable with `--no-fallback`.

Output: `<output>/<title> - <artist>.flac` plus a matching `.lrc`, with title / artist / album / lyrics / cover tags embedded.
Album / artist downloads also save `cover.jpg` in the album directory (unless a `cover.*` / `folder.*` image exists).
Playlist / chart / album / user / `artist --top` downloads can also write `<name>.m3u8` in their directory, listing the tracks in
the original order (every track whose file is in the directory, including ones skipped this time because of the archive);
off by default, enable with `[defaults] m3u = true`.

Downloads are resumable: after an interruption (Ctrl-C, network loss, failure) the partial file is kept as `.part`,
and running the same command again continues from where it stopped. Exit code is 130 on Ctrl-C and 1 if any track failed.

## Command-line reference

Run `uta <command> --help` for the full text at any time.

### Global options

Available on every command.

| Option | Description |
|---|---|
| `--config <PATH>` | Config file path (default `~/.config/uta/config.toml`) |
| `-v, --verbose` | Debug logging; `-vv` for more |
| `--proxy <URL>` | Proxy: `http://`, `https://`, `socks5://`, `socks5h://`; `none` disables proxies entirely (including environment variables). Defaults to `[network] proxy`, then the `HTTPS_PROXY` etc. environment variables |
| `--reset-breakers` | Clear the endpoint circuit-breaker cache before running (see "Endpoint circuit breakers") |
| `-h, --help` / `-V, --version` | Help / version |

### Common download options

Shared by `search`, `get`, `playlist`, `album`, `artist`, `chart` and `user`. When not given on the command line, the value comes from
`[defaults]` in the config file, then from the built-in default.

| Option | Default | Description |
|---|---|---|
| `-s, --source <SOURCE>` | `qq` | Source: `qq` \| `netease` (or `163`) \| `migu` (search / get only). Pasted links pick their source automatically; only `search` accepts several (`-s qq,163`) |
| `--lossless` | off | Keep lossless results only; tracks without a lossless link are dropped |
| `--no-fallback` | off | Don't look for the same song on another source when this source has no link |
| `-q, --max-quality <LEVEL>` | `master` | Highest quality tier, low to high: `std` (≤192k), `hq` (320k), `sq` (16-bit FLAC), `hires` (24-bit FLAC), `atmos`, `master` (often 150–200MB per track) |
| `-o, --output <DIR>` | current dir | Output directory |
| `-j, --jobs <N>` | `8` | Link-resolving concurrency (1–64) |
| `-J, --download-jobs <N>` | `4` | Download concurrency (1–16) |
| `--name <TEMPLATE>` | see above | File name template; `/` makes subdirectories |
| `--archive <FILE>` | none | Download archive: skip songs in it and record new downloads |
| `--no-archive` | off | Don't use the download archive for this run (overrides the config) |
| `--report <FILE>` | none | Write a JSON summary of the run (`-` for stdout; tables then go to stderr); ignored with `--json`. See "Download summary" |
| `--convert <PRESET>` | none | Convert each track right after it is downloaded and tagged, with an external ffmpeg (same presets as `uta convert -t`, e.g. `alac`, `mp3-320`). See below |
| `--no-convert` | off | Don't convert in this run (overrides `convert` in the config) |
| `--ffmpeg <PATH>` | auto | ffmpeg for `--convert` (file or directory); same lookup as `uta convert` |
| `--sample-rate <HZ>` | keep | With `--convert flac` / `alac`: downsample when the download is higher (never upsamples) |
| `--bit-depth <16 or 24>` | keep | With `--convert flac` / `alac`: reduce the bit depth when the download is higher |

With `--convert`, ffmpeg is located and checked before anything is resolved or downloaded. Each track is converted once it has
been downloaded and tagged; on success the downloaded file is deleted and only the converted one is kept (same name, new extension;
tags, cover and lyrics are carried over, the `.lrc` is unchanged). Conversion follows the same rules as `uta convert`: a track
already in the target format, or a lossy download with a lossless target, is kept as it is (the line says why); an existing file at
the target name is never overwritten. If ffmpeg fails, the downloaded file is kept and the track counts as failed (convert it later
with `uta convert`). A track is skipped when either the downloaded name or the converted name already exists, so existing files are
never converted. With `--sample-rate` / `--bit-depth`, a FLAC download above the limit is re-encoded in place (e.g.
`-q master --convert flac --bit-depth 16 --sample-rate 44100` turns a ~170 MB master into a ~30 MB CD-quality FLAC); one already
within the limit is kept. These two only work together with `--convert` to a lossless preset. At most one ffmpeg per CPU core (max 8) runs at a time. `uta sync` uses `convert` from the config; `uta upgrade`
never converts.

### `uta search <keyword>`

Search → table → interactive multi-select → download.

| Option | Default | Description |
|---|---|---|
| `-n, --num <N>` | `10` | Results per page (1–200); with several sources, N from each |
| `-p, --page <N>` | `1` | Page to start from (page N starts at result `(N-1)*num+1`); "▶ load next page" at the end of the picker appends more |
| `--json` | off | Print JSON only; no prompt, no download |
| `--no-merge` | off | With several sources, list duplicates too (by default the same song is kept once, in the better quality) |
| `--live` / `--no-live` | off | Keep only live versions (title or album contains Live / 现场 / 演唱会 / 巡回) / drop them; the two conflict |

### `uta get <SONG>...`

Download by song id or link, non-interactively. Accepts several at once: QQ songmid or numeric songid, NetEase numeric id
(add `-s netease`); QQ / NetEase links (including short share links) pick their source automatically and can be mixed.

An entry can also be `title - artist` (or just a title): the current source is searched (top 5) and the first result with the
same title — and the same artist, when given — is used; entries with no match are reported as not found and the exit code
is 1. Plain digits, 14-character alphanumerics (QQ songmid) and links are treated as ids; anything else as a title.

| Option | Description |
|---|---|
| `-i, --input <FILE>` | Read entries from a file, `-` for stdin; one per line, blank lines and `#` lines ignored; can be mixed with arguments |

### `uta playlist <playlist>`

Download a whole playlist to `<output>/<playlist name>/`. Takes a playlist link or ID, e.g.
`https://y.qq.com/n/ryqq/playlist/7039749142` or `https://music.163.com/#/playlist?id=3778678`,
or a keyword: anything that is neither a link nor all digits searches playlists (QQ or NetEase, `-s`) and lists the
top 10 matches (name, creator, track count, play count) to pick one from. `[[sync]]` entries still need a link or ID.
In a terminal every track starts selected.

| Option | Description |
|---|---|
| `-n, --num <N>` | Only the first N tracks |
| `--json` | Print JSON only; no prompt, no download (for a keyword: the playlist matches) |
| `-y, --yes` | Skip the prompts: for a keyword take the first match; download every track |

### `uta album [keyword|link]`

Download an album to `<output>/<artist> - <album>/`, with track / disc numbers tagged. Takes an album keyword or link,
or use `--mid`.

| Option | Description |
|---|---|
| `--mid <MID>` | Album id: QQ 14-char albummid or numeric albumID, NetEase numeric id |
| `-n, --num <N>` | Only the first N tracks |
| `--json` | Print JSON only; no prompt, no download (for a keyword, prints the album search results) |
| `-y, --yes` | Skip the prompts: for a keyword take the first album, and download every track |
| `--fill <DIR>` | Fill in a local folder instead: match the album's tracks against files already in `DIR` (by tag, or file name when tags are missing; same title/artist, duration within 5s), and only download what's missing, straight into `DIR` (ignores `-o`) |

### `uta artist [name|link]`

List an artist's albums (release date / type / track count) → multi-select → download each into its own directory.
Takes an artist name or link, or use `--mid`.

| Option | Default | Description |
|---|---|---|
| `--mid <MID>` | | Artist id: QQ 14-char singermid, NetEase numeric id |
| `-t, --type <TYPE>` | all | Only these types (comma-separated): `studio`, `ep`, `single`, `live`, `other` (instrumentals etc.) |
| `--order <ORDER>` | `new` | Sort: `new` by release date, newest first; `hot` by popularity |
| `-n, --num <N>` | | Only the first N albums (after type filtering) |
| `--top [N]` | `50` | Download the artist's N most popular songs instead of albums, to `<output>/<artist> - 热门歌曲/` (NetEase gives at most 50; can't be combined with `-t` / `-n`) |
| `--json` | | Print the album list (with `--top`: the songs) as JSON only; no prompt, no download |
| `-y, --yes` | | Skip the prompt and download every listed album (with `--top`: every song) |

### `uta chart [name|id]`

Charts. Without an argument, lists every chart of the current source (group / update schedule / track count / id) and lets
you pick one; with a (partial) chart name or id, uses that chart (several matches are listed). Downloads to
`<output>/<source> - <chart name>/` — the directory has no date, so re-running with an archive keeps it in sync.
Options as for `playlist` (`-n`, `--json`, `-y`); without a chart, `--json` prints the chart list.

### `uta user <user>`

List a user's public playlists → multi-select (nothing selected by default) → download each to `<output>/<playlist name>/`.
Takes a profile link or user id: NetEase `https://music.163.com/#/user/home?id=32953014` or the numeric id (with `-s 163`);
QQ `https://y.qq.com/n/ryqq/profile/create?uin=owEz7enz7eolov**`, the encrypted uin from that link, or a QQ number.
Empty playlists are not listed.

NetEase lists the playlists the user created — including 「喜欢的音乐」, which is public by default — and the ones they
saved. QQ only exposes the playlists a user created: 「我喜欢」 and saved playlists need login.

| Option | Description |
|---|---|
| `--created` | Only playlists the user created (NetEase; QQ only has these anyway) |
| `-n, --num <N>` | Only the first N playlists |
| `--json` | Print the playlist list as JSON only; no prompt, no download |
| `-y, --yes` | Skip the prompt and download every listed playlist |

### `uta tag <file or directory>...`

Fill in tags, album track/disc numbers, cover, embedded lyrics and a matching `.lrc` for existing audio files (directories are searched recursively
for flac / mp3 / m4a / ogg). Title and artist come from the file's tags, or from its name (`[NN. ]title - artist`) when
missing; searching also uses the album tag when present, and a result is used only if the title matches, the artist matches (when known) and the duration is within 5s.
Otherwise the file is skipped and reported. When track/disc numbers are missing (or `0`), the album track list is looked up (with per-album caching) to fill `TRACKNUMBER`/`TRACKTOTAL`/`DISCNUMBER`/`DISCTOTAL`, etc. Existing tag fields and `.lrc` files are never overwritten. The exit code is 1
if any file was unmatched or failed.

| Option | Default | Description |
|---|---|---|
| `-s, --source <SOURCE>` | `[defaults] source` | Sources to match against, several allowed (`-s qq,163`), tried in order |
| `--dry-run` | off | Only show what each file matches; write nothing |
| `-j, --jobs <N>` | `4` | Concurrency (1–16) |

### `uta upgrade <file or directory>...`

Upgrades existing lossy files (mp3 / m4a / ogg) to lossless. Matching works like `uta tag` (tags or file name; same title and artist,
duration within 5s), and only lossless links (sq or better) are accepted. The new file goes next to the old one with the same name and a
new extension (`晴天 - 周杰伦.mp3` → `晴天 - 周杰伦.flac`). After a successful download the original is moved to
`<scanned dir>/.uta-replaced/<relative path>` (` (1)` is appended on name clashes) for you to delete once checked; if the download
fails the original is left alone. When a lossless file with the target name already exists, nothing is downloaded and only the original
is moved; when several originals map to the same new file (e.g. `a.mp3` and `a.m4a`), only the first is upgraded. The download archive is not used for skipping (upgraded songs are usually in it already), but successful upgrades are recorded.
`.uta-replaced/` is never scanned by `upgrade` / `tag` / `dupes` / `organize`. Exit code is 1 if any file was unmatched or failed.

| Option | Default | Description |
|---|---|---|
| `-s, --source <SOURCE>` | `[defaults] source` | Sources to match against; several are tried in order |
| `-q, --max-quality <LEVEL>` | `master` | Highest tier (at least `sq`) |
| `-j` / `-J` | `8` / `4` | Matching / download concurrency |
| `--no-fallback` | off | Don't look for links on another source |
| `--dry-run` | off | Only list what each file would be upgraded to; download nothing |
| `--report <FILE>` | none | JSON summary; entries also have `original` and `replaced` (where the original went) |

### `uta sync [name or number...]`

Syncs the subscriptions listed as `[[sync]]` in the config file, one after another. Each one is the matching command with `-y`, and only
songs not yet in the download archive are downloaded; a failing entry doesn't stop the rest. A download archive is required: without
`[defaults] archive`, `~/.local/share/uta/archive.txt` is used (with a notice). Good for cron / systemd timers.

```toml
[[sync]]
name = "favourites"            # optional; `uta sync favourites` syncs only this one (numbers work too)
kind = "playlist"              # playlist | chart | album | artist-top | user
target = "https://y.qq.com/n/ryqq/playlist/7039749142"   # link / id / chart name / album keyword / artist name / user id
source = "163"                 # optional; links pick their source automatically
output = "~/Music/playlists"   # optional; default [defaults] output
num = 50                       # optional; first N tracks (artist-top defaults to 50; for user, the first N playlists)
```

A `chart` name matching several charts uses the first one (as `uta chart -y` does).

| Option | Description |
|---|---|
| `--list` | List all subscriptions |
| `--dry-run` | Only show how many new songs each subscription has; resolve and download nothing |
| `--lossless`, `--no-fallback`, `-q`, `-j`, `-J`, `--report` | As in the common download options |

### `uta dupes <file or directory>...`

Finds duplicate songs offline: no network access, no files changed. Title, artist and album come from the tags (or the file name for title/artist).
Files whose normalized title (case, full-/half-width and whitespace ignored, trailing bracketed version notes removed), first artist,
album and version markers match, and whose durations are within 5s, count as the same song. Version markers (`Live`, `伴奏`, `解说`,
`粤语`, `国语`, `Remix`, any bracket containing `版`, …) are read from both the title tag and the file name, so a studio track and a
live/instrumental/narration version are never grouped together, and songs from different albums are never grouped either. Each group
marks the version to keep: lossless first, then bit depth, sample rate, bitrate and file size. `--json` prints
`[{title, artist, files: [{path, format, bits, sample_rate, bitrate, size, duration, keep}]}]`.

Quick cleanup: `--clean` moves every version that is not marked "keep" (plus its same-name `.lrc`, unless the kept file shares it) to
`<scanned dir>/.uta-duplicates/<relative path>` (` (1)` is appended on name clashes), so nothing is lost and you can move files back by
hand; `--delete` removes them permanently instead (asks you to type `yes`; use `-y/--yes` to skip, required when not on a terminal).
`--dry-run` only reports how many files would go. `.uta-duplicates/` is never scanned again. `--clean` / `--delete` cannot be combined
with `--json`.
If a removed version sits in an album folder (it has an `ALBUM` tag and is not directly under the scanned directory) while the version to keep does not,
the kept file (and its `.lrc`) is moved into that album folder too, so the album stays complete; a kept file that is already in some album
folder stays where it is, and an existing file of the same name in the album folder is never overwritten.

### `uta organize <file or directory>...`

Offline: sorts audio files into per-album subfolders based on their `ALBUM` tag (and `ARTIST` when present), named
`<artist> - <album>/` like `uta album` downloads do. A directory given on the command line is its own sort root (nested
files are moved straight under it); a single file uses its parent directory as the root. Files with no album tag are left
in place and reported; a file already in its target folder is left alone (safe to re-run); if the target path is already
taken (by another file, or by another file in this same run), that move is skipped rather than overwritten. A moved
file's matching `.lrc` (same name, same folder) is moved along with it. No tags are changed, nothing is downloaded.

| Option | Description |
|---|---|
| `--dry-run` | Only show where each file would move; move nothing |
| `--json` | Print `[{path, status, to}]` instead (`status`: `move` / `already_in` / `no_album` / `conflict` / `broken`) |
| `--layout <album\|apple>` | `album` (default): `<artist> - <album>/`, file name unchanged. `apple`: Apple Music style `<album artist>/<album>/[<disc>-]<track> <title>.ext` — uses the `ALBUMARTIST` tag (falls back to `ARTIST`), `Compilations/` for files flagged as compilations, `Unknown Album/` when there is no album tag, `Unknown Artist/` when there is no artist; the disc prefix appears only for multi-disc albums; **files are renamed** (title from tag, falling back to the old name). Files with neither artist nor album are still skipped |

### `uta convert <file or directory>... -t <PRESET>`

Offline: converts local audio files with an **external ffmpeg** (not bundled). ffmpeg is looked up in `--ffmpeg`, then the current
directory, the directory of the `uta` executable, and `PATH`; if none is found (or the build lacks the needed encoder) it prints an
error and exits before touching anything. The new file goes next to the old one with the same name and a new extension
(`晴天.flac` → `晴天.m4a`); the original is moved to `<scanned dir>/.uta-converted/<relative path>` (` (1)` is appended on name
clashes), so nothing is ever deleted. Tags, embedded cover and lyrics are carried over; a sidecar `.lrc` stays where it is.
Each file is converted to a temporary file first, so a failure leaves the original untouched. `.uta-converted/` is never scanned by
`upgrade` / `tag` / `dupes` / `organize` / `convert`. Exit code is 1 on failures, conflicts or unreadable files.
With `-o <DIR>` nothing is moved: the originals stay put and the converted files are written under `<DIR>` instead.

| Preset (`-t`) | Output |
|---|---|
| `flac` | FLAC (lossless) |
| `alac` | Apple Lossless in `.m4a` (lossless) |
| `mp3-320` `mp3-256` `mp3-192` `mp3-128` | MP3, constant bitrate (libmp3lame) |
| `mp3-v0` `mp3-v2` | MP3, variable bitrate (about 245 / 190 kbps) |
| `aac-256` `aac-192` `aac-128` | AAC-LC in `.m4a` (ffmpeg's built-in encoder) |

Lossy files (mp3 / aac / ogg) are never converted to a lossless preset (skipped, not an error). Lossy → lossy between
different codecs (ogg → mp3, aac → mp3, mp3 → aac) is allowed with a warning, or skipped with `--skip-lossy`; for the same
codec (mp3 → mp3, aac → aac) a file is only re-encoded when its bitrate is above the target (to shrink it), and `--skip-lossy`
still allows that. Files already in the target format are skipped. If the target name is taken by another file (or by another
file in the same run), that file is skipped rather than overwritten.

With `--skip-lossy` and `-o <DIR>`, a skipped lossy file is not just ignored: the original is copied to `<DIR>` under the same
relative path and with its original extension (e.g. `out/晴天.ogg`), and an older converted file at the target name
(`out/晴天.mp3`) is deleted, so the output directory holds "converted lossless + original lossy" instead of a degraded
second-generation transcode. Replacements run before conversions, so when the same name also has a lossless source (e.g. both
`晴天.flac` and `晴天.ogg`), the stale file is removed first and the lossless file is then converted to `out/晴天.mp3` in the same run.

| Option | Default | Description |
|---|---|---|
| `--ffmpeg <PATH>` | auto | ffmpeg executable (or the directory containing it) |
| `-o, --output <DIR>` | off | Leave the originals alone and write the results under `<DIR>`, keeping the path relative to the scanned directory (existing targets are skipped, never overwritten); files already in the target format are not copied (with `--skip-lossy`, lossy originals are) |
| `--sample-rate <HZ>` | keep | `flac` / `alac` only: downsample when the source is higher (never upsamples) |
| `--bit-depth <16 or 24>` | keep | `flac` / `alac` only: reduce the bit depth when the source is higher |
| `--skip-lossy` | off | Skip lossy → lossy conversions between different codecs to avoid a second lossy generation; same-codec bitrate reduction still runs. With `-o`, put the original lossy file into the output dir and delete the older converted file there |
| `--dry-run` | off | Only list what would be converted (still requires ffmpeg) |
| `-j <N>` | CPU cores (max 8) | Concurrent ffmpeg processes |

### Download summary (`--report`)

```json
{
  "ok": 12, "skipped": 3, "failed": 1, "unresolved": 2, "archived": 5,
  "items": [
    {"status": "downloaded", "source": "qq", "id": "001zMQr71F1Qo8", "title": "夜曲", "artist": "周杰伦",
     "album": "十一月的萧邦", "path": "/music/夜曲 - 周杰伦.flac", "quality": "SQ无损", "ext": "flac", "size": 30123456}
  ]
}
```

`status` is `downloaded`, `skipped` (file already exists), `failed`, `unresolved` (no suitable link) or `archived` (in the download
archive). Empty fields are omitted; there are also `fallback` (the source of a cross-source link), `error`, and for upgrade `original` (the original file) and `replaced` (where it was moved). Upgrade also lists every unmatched or unreadable file (with only `original` and `error`).
The summary is written even when downloads fail or Ctrl-C is pressed, covering what finished.

### Endpoint circuit breakers

A third-party endpoint that is blocked by risk control (30 minutes), still unreachable after retries (10 minutes), or out of quota (tang,
2 minutes) is tripped. The state is cached in `~/.cache/uta/breakers.json`, so later runs skip it instead of waiting for timeouts again.
`uta doctor` always tests every endpoint and updates the cache; `--reset-breakers` clears it.

### Other commands

| Command | Description |
|---|---|
| `uta doctor [-s qq,163]` | Check search, lyrics and every download endpoint per source (run this first if downloads fail); `-s` defaults to `[defaults] source` |
| `uta config path` | Show the config file path |
| `uta config init [--force]` | Write a config file from the example; `--force` overwrites an existing one |
| `uta config update [--dry-run]` | Append third-party endpoint sections added in newer versions to an existing config file (existing content is left untouched); `--dry-run` only prints them |
| `uta completions <SHELL>` | Print a completion script: `bash`, `zsh`, `fish`, `powershell`, `elvish` |

### Exit codes

| Code | Meaning |
|---|---|
| `0` | Success (including cancelling the picker) |
| `1` | Error, or some tracks failed to download |
| `130` | Interrupted by Ctrl-C (unfinished `.part` files are kept for resuming) |

## Configuration

```bash
uta config init      # create the config file (same content as config.example.toml)
uta config path      # show the config file path
uta config update    # after upgrading uta: add newly supported endpoints to an existing config
```

The config file lives at `~/.config/uta/config.toml` on Linux (the platform config directory elsewhere), or pass `--config <path>`.
Third-party endpoint URLs are **only** read from the config file and are never compiled into the binary.

- `[vkeys]` / `[haitang]` / `[tang]`: QQ Music third-party endpoints, tried in this order. vkeys is the primary one;
  haitang (master, else lossless; 2–9 s per request) is asked whenever vkeys didn't reach the top quality (e.g. only SQ),
  and tang (rate-limited) only when there is still no lossless. Without them only the official endpoint is used (usually no lossless).
  When the config file lacks an endpoint section that a newer uta knows about, a hint suggests `uta config update`; to turn an
  endpoint off on purpose, keep its section with `url = ""`.
- `[netease.tmetu]` / `[netease.chksz]` / `[netease.jfjt]` / `[netease.yutangxiaowu]` / `[netease.cocodownloader]` / `[netease.bugpk]`:
  NetEase third-party endpoints (no keys needed), tried in this order; an endpoint that is unreachable or blocked is skipped
  for a while (see "Endpoint circuit breakers"). Without them only the
  official endpoint is used, which gives 320k for free tracks and nothing for paid ones when not logged in.
- `[network]`: `proxy` (same as `--proxy`).
- `[[sync]]`: subscriptions for `uta sync`, see above.
- `[defaults]`: default `source`, `output`, `max_quality`, `jobs`, `download_jobs`, `name`, `album_name`, `archive`, `m3u`, `report`,
  `convert` (a `--convert` preset), `ffmpeg` (path used by `convert`), `convert_sample_rate` / `convert_bit_depth` (like
  `--sample-rate` / `--bit-depth`; ignored when the preset is lossy).
  `source = "163"` makes NetEase the default; `source = ["qq", "163"]` makes `search` use both (other commands use the first).
  Priority: command line > config file > built-in defaults.

## Design

| Aspect | Choice |
|---|---|
| Search | QQ official `musicu.fcg` `DoSearchForQQMusicMobile`; NetEase `cloudsearch/pc`; Migu `search_all.do` |
| Download links | QQ: third-party (vkeys → haitang → tang) first, official `GetVkey` as fallback; NetEase: third-party (tmetu → chksz → jfjt → yutangxiaowu → cocodownloader → bugpk) first, official eapi as fallback; Migu: official H5 `listen-url` only (320k) |
| Concurrency | tokio; all results are resolved in parallel |
| TLS | rustls (no OpenSSL, fully static musl builds) |
| Tags | lofty |
| Interaction | inquire |

Protocol notes (in Chinese): [`docs/qq-protocol.md`](https://docs.rs/crate/uta/latest/source/docs/qq-protocol.md), [`docs/netease-protocol.md`](https://docs.rs/crate/uta/latest/source/docs/netease-protocol.md), [`docs/migu-protocol.md`](https://docs.rs/crate/uta/latest/source/docs/migu-protocol.md).
The full config template: [`config.example.toml`](https://docs.rs/crate/uta/latest/source/config.example.toml).

## Building

```bash
cargo build --release

# Fully static Linux binary (x86_64-unknown-linux-musl, no dynamic dependencies)
./scripts/build-musl.sh
# output: target/x86_64-unknown-linux-musl/release/uta
```

`ring` (used by rustls) contains C code, so the musl build needs a C compiler targeting musl. The script looks for, in order:
the `CC_x86_64_unknown_linux_musl` environment variable → `x86_64-linux-musl-gcc` / `musl-gcc`
(Debian/Ubuntu: `apt install musl-tools`) → `zig`.

### NixOS / Nix

The repository ships a `flake.nix` (rust-overlay stable + rust-analyzer + musl target + musl gcc); with direnv it loads automatically:

```bash
direnv allow          # first time; or run `nix develop` manually
cargo test
scripts/build-musl.sh # the devshell sets CC_x86_64_unknown_linux_musl
```

The toolchain version is pinned by `flake.lock`; upgrade with `nix flake update rust-overlay`.

### CI and releases

- `.github/workflows/ci.yml`: on pushes to main and PRs — `fmt --check`, `clippy -D warnings` (also with `--no-default-features`),
  `cargo test`, `cargo package`, and a static musl build. Network tests are marked `#[ignore]` and don't run in CI.
- `.github/workflows/release.yml`: on `v*` tags — builds and smoke-tests Linux musl, macOS arm64 and Windows x64 (clippy / tests run in CI),
  publishes all archives (with `.sha256`) to GitHub Releases, then publishes to crates.io
  (token from the `CRATE_TOKEN` secret of the `crate` environment). Manual runs only build, without publishing.
  The tag must match the version in `Cargo.toml`:

```bash
# bump `version` in Cargo.toml (e.g. 0.2.0) and commit first
git tag v0.2.0 && git push origin v0.2.0
```

## Out of scope (for now)

- Other platforms (e.g. Kugou: download links are blocked by risk control without login)
- QMCv2 decryption of encrypted VIP formats (`.mflac` / `.mgg`)
- Login cookies / VIP credentials
- The slow and unstable third-party endpoints from musicdl's lower tiers

## License

[PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0/) — non-commercial use only.
