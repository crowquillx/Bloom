# Images

Posters, backdrops, logos and portraits go through one cache in `crates/bloom-images`. The interface
uses it by way of `crates/bloom/src/live/pictures.rs`.

## Identity

A picture is known by its `ArtworkRef`: connection, owner, kind, index, tag and width ([canonical
models](canonical-models.md#artwork-identity)). **An identity never holds a credential or a signed
address.** The address is worked out only when the picture has to be loaded, is not stored and is
not logged. The disk index holds hashes, so an address cannot be read back from it.

A new token or a newly signed address therefore does not load anything again; a changed picture has
another tag and does.

Jellyfin scales pictures to the wanted width on the server. A Silo picture has the size its address
was made for.

## Loading

`ImageCache` hands out a ticket for each request. Dropping the ticket withdraws it.

- Requests for the same picture at the same size share one load. It ends only when nobody wants it.
- What is on screen goes before what is read ahead (`Priority`).
- A download may take 15 seconds and 20 MiB, and a decoded picture 192 MiB. `ImageLimits` holds
  these.
- A picture is scaled down to cover the wanted box, never up.
- On a 401 or 403 the address or sign-in is renewed once. A collection's artwork has nothing to
  renew it from, and a title's extra picture that the server no longer lists shows nothing, never
  the picture now in its place.
- A failure is not remembered. While the picture is on screen it is asked for again after 5 seconds,
  then with growing pauses up to 5 minutes. A picture that does not exist or cannot be read is not.

Decoded pictures are held only by the interface, up to 192 MiB; the cache's own memory is switched
off, as it would hold everything twice. Rounded corners are drawn, so there are no rounded copies.

When playback starts, decoded pictures are dropped to leave the memory to mpv (`PlaybackTrimmer`).
In performance mode the files go too.

## On disk

The files are in `bloom_images` in Bloom's cache folder (`Paths::app_cache_dir`), with their index
in `cache_index.db`. One thread owns both.

- The size limit is `image_cache_size_mb` in the [settings](config.md), 500 by default and at least
  50. A change applies at once.
- Over the limit, the pictures not used for longest go until 80 % is left.
- At the start the index and the files are compared, and what has no counterpart goes.
- A damaged file is loaded again. A damaged index, or one of another version, is made anew.
- Without a usable folder Bloom works without the disk cache.

The folder can be deleted at any time while Bloom is not running.

## Troubleshooting

- **Pictures are missing**: look for the `IMAGE_CACHE` category in the log. It never shows
  addresses.
- **An artwork format is not shown**: AVIF, HEIF, BMP, TIFF, ICO and SVG are not supported.
- **Memory use during playback**: the `GPU_TRIM` category says when pictures were dropped.

## Tests

`cargo test -p bloom-images`: `tests/cache.rs` for loading and sharing, `tests/store.rs` for the
disk.
