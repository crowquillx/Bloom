# Parity: bloom-images

C++ reference: `src/ui/ImageCacheStore.*`, `src/ui/ImageCacheProvider.*` and the cache half of
`src/utils/GpuMemoryTrimmer.*`. Rust paths are under `crates/bloom-images`. Artwork identities
(`ArtworkRef`) live in `bloom-models`; resolving and renewing addresses belongs to the providers.

## Disk cache

| Behaviour | Status | Rust |
|---|---|---|
| `bloom_images` in the app's cache directory, `cache_index.db`, schema 3, SHA-256 keys, first 32 digits as file name. A cache the Qt app wrote is read as it is | done, unverified: tested against an index built with the C++ statements, not against a cache of a real install | `src/store.rs`, `CacheOptions::from_config` |
| One worker thread owns the connection and the files | done | `src/store.rs` |
| Atomic replacement, size accounting, revisions that grow past a clock set back | done | `src/store.rs` |
| Older or newer schema: index and files are rebuilt | done | `src/store.rs` |
| Corrupt index is replaced, including damage that only shows when the table is read; without a usable index images still load | done | `src/store.rs` |
| Startup reconciles missing files, wrong sizes and orphans | done | `src/store.rs` |
| Eviction, least recently used first, down to 80% of the limit, past deletions that fail | done | `src/store.rs` |
| Uses are recorded | done; collected for half a second and written together, so a crash loses the latest | `DiskStore::touch` |
| A write waits for the disk before the image shows | changed: the image shows first. Past 64 MiB waiting for the disk, loading threads wait | `DiskStore::write_later` |
| A write whose row cannot be stored | changed: the file is deleted and the old row goes at its next lookup; C++ repaired it at once | `src/store.rs` |

## Loading

| Behaviour | Status | Rust |
|---|---|---|
| Artwork by reference, and plain URLs | done | `ImageSource` |
| Requests for one identity and size share a job; one subscriber leaving does not end it, the last one does | done | `src/cache.rs` |
| A job is gone before its subscribers hear of it, so they can ask again at once | done | `src/cache.rs` |
| Limits: 20 MiB per download, 192 MiB decoded, 15 s per attempt and per renewal | done | `ImageLimits` |
| One attempt per load; 401 and 403 renew an artwork's address once, plain URLs never | done | `src/fetch.rs` |
| Failures are not remembered: the next request tries again. C++ has no negative cache either | done | `src/cache.rs` |
| A damaged file is dropped, unless it was replaced meanwhile, and downloaded again | done | `src/cache.rs` |
| An image over the decoded limit fails without a download and keeps its file | done | `src/cache.rs` |
| Images cover the requested size, keep their shape and are never enlarged | done | `Fit::Cover` |
| Centre crop at the requested shape | done; the crop of C++'s rounded variants, now for any request | `Fit::Crop` |
| Clearing ends open requests and nothing begun before it is stored afterwards | done; does not wait for the files | `ImageCache::clear` |
| Statistics without identities | done; without the counters for rounded images | `ImageCache::stats` |
| Setting `image_cache_size_mb` | done; also applies while running, C++ needed a restart | `ImageCache::follow_config` |
| Decoded images in memory | changed: 192 MiB of images at their requested size, least recently used go first. C++ kept 50 MB of originals and scaled again for every card. `bloom` turns this off and keeps the same amount itself, ready to draw | `src/memory.rs`, `live/pictures.rs` in `bloom` |
| Visible requests before prefetches, and prefetches on at most half of the downloads (new) | done | `Priority`, `ImageTicket::set_priority` |
| Playback drops decoded images once, and with `performance_mode_enabled` the disk cache too | done; the UI has to report playback and drop its textures | `src/playback.rs` |
| A picture that failed because the server was away is asked for again while it is on screen, after 5 s and then ever longer pauses up to 5 min (new) | done | `live/pictures.rs` in `bloom` |
| Scene graph and GPU resource release (`GpuMemoryTrimmer`) | done in `bloom`: `live/pictures.rs` | |

## Formats

| Behaviour | Status | Rust |
|---|---|---|
| JPEG, PNG, WebP, GIF (first frame); EXIF rotation ignored, as in Qt | done | `src/decode.rs` |
| AVIF, HEIF, BMP, TIFF, ICO and SVG | missing: Qt decoded some of these when their plugins were installed. Bloom's build guaranteed only WebP besides Qt's own formats | |
| Colour profiles | ignored, as before | |

## Rounded images

Not ported on purpose. Corners are rounded on the GPU, so no rounded copy is generated, looked up or
announced: `requestRoundedImage`, `roundedImageReady`, `setDefaultRoundedParams`, the ready map. The
settings `rounded_image_mode` and `rounded_preprocess_enabled` have no effect here. Rounded files an
earlier version left behind count towards the limit and are evicted as they age.

## Tests

| C++ | Status | Rust |
|---|---|---|
| `ImageCacheStoreTest`, all 13 | done | `tests/store.rs` |
| `ArtworkRefreshTest`: `webpDecoderIsAvailable` | done | `src/decode.rs` |
| `ArtworkRefreshTest`: `missingArtwork*`, `tokenFree*`, `identicalRequests*`, `sizedImages*`, `destroyingSubscriber*`, `concurrentRequest*`, `terminalSignal*`, `lastSubscriber*`, `clearCancelsJobs*`, `networkDeadline*`, `artworkRefreshDeadline*`, `networkResponseSize*`, `decodedMemory*`, `decodedLimit*`, `authorizationFailure*` | done | `tests/cache.rs` |
| `ArtworkRefreshTest`: `widthAdjusted*`, `transientSources*`, `signedUrl*` | not here: `bloom-models` (`tests/models/artwork.rs`) owns identities | |
| `ArtworkRefreshTest`: `existingRounded*`, `roundedRequest*`, `revisionRace*`, `failedRounded*`, `clearCancelsRounded*` | dropped with rounded variants | |
| `ArtworkRefreshTest`: `jellyfinRefresh*`, `siloRefresh*` | not here: provider crates and `bloom-services` | |
| Damaged and truncated indexes, a row pointing outside the cache, truncated images, decompression bombs, crowds of subscribers, priorities, a panicking fetcher, playback (new) | done | `tests/`, `src/decode.rs` |

Not measured: scrolling a real 4K grid. No real server, display or Windows machine was used.
