# koel frontend audit (referee, 2026-07-15)

koel is a Vue-SPA + Laravel-API app. Per the corpus ruling, a koel candidate is kept
ONLY if its ground-truth symbol is a PHP backend class (Service / Repository / Model /
Job / Controller / FormRequest / Rule / Value object) pointed at by a PHP-level symptom.
Dropped: targets that are really a Vue component, an API-serialization quirk, or a
frontend display behavior — those are not the PHP semantic-search case.

**Result: 27 mined → 25 kept, 2 dropped.**

koel's backend is more substantial than a typical SPA (library scanning, streaming,
storage adapters, podcasts, smart playlists) — so most candidates are genuine PHP
backend targets (streaming headers, id3 lyrics parsing, S3 key derivation, SQL GROUP
BY / leftJoin, podcast Last-Modified sync, custom validation Rules, Eloquent accessors).

## Dropped (2) — frontend display behavior

| PR | query | target | why dropped |
|----|-------|--------|-------------|
| #2541 | accept grid/list/table on view-mode preferences | `AlbumsViewModePreference::{assert,cast}` (Values/User/Preferences) | grid/list/table is a UI display mode; the symptom is frontend view-mode behavior, not a PHP-level malfunction |
| #2542 | normalize legacy 'list' view mode for albums and artists | `AlbumsViewModePreference::{assert,cast}` / `ArtistsViewModePreference` | same — legacy view-mode normalization is a frontend-display concern (also near-duplicate of #2541) |

## Kept (25)

All 25 survivors target PHP backend classes with PHP-level symptoms. Representative:
Services (SongService, PodcastService, PlaylistService, Streamer, EncyclopediaService,
ImageWriter, ProxyAuthService, ModelImageObserver), Repositories (Album/Artist),
Models/Concerns (HasSongAttributes S3 key, HasArtistAttributes null-safe accessor),
FormRequests (Playlist rules, queue-state rules), Rules (SafeUrl, HasAudioContentType
HEAD→GET fallback), Builders (ArtistBuilder leftJoin), Value objects (ScanInformation
id3, EpisodePlayable redirect validation).

Note: query PHRASING quality (e.g. #2020 "Update ProxyAuthService.php to fix #2015"
names the file) is a separate concern handled in the main referee audit, not here.
