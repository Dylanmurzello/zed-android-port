# Fonts with only COLRv1 color glyphs are left out

**Status:** Active
**Phase / Commit:** Zdroid 0.22.1
**Files:** `crates/gpui_android/src/platform.rs` (`load_system_fonts`,
`has_only_colr_version_1_color`, `map_font_file`, `add_mapped_fonts`)

## Problem

With 0.22.0 on the reference tablet (2026-12-12), emoji other than flags drew
as blank cells in the editor and the terminal: 😀, 🚀, ❤️ and ✅ left gaps,
while 🇹🇷 drew in color.

## Constraint

- gpui rasterizes glyphs with swash 0.2.10, which draws color glyphs from COLR
  version 0 layers and from CBDT and sbix bitmaps. It reads only COLR's
  version 0 base glyph records (`swash/src/scale/color.rs`), so it has nothing
  to draw for a COLR version 1 glyph.
- For emoji, cosmic-text 0.19 falls back to the family "Noto Color Emoji" by
  name (`cosmic-text/src/font/fallback/unix.rs`, which Android uses too).
- Since Android 13, Android ships that family as
  `/system/fonts/NotoColorEmoji.ttf` in COLRv1, which its own renderer draws
  ([Android 13 features](https://developer.android.com/about/versions/13/features),
  "Color vector fonts"). On the tablet the font has 3708 COLR version 1
  glyphs and no version 0 records, and the outlines under its emoji are empty,
  so swash draws nothing for them.
- The tablet's `/system/etc/fonts.xml` lists its emoji fonts in this order:
  `SamsungColorEmoji.ttf` (CBDT), `NotoColorEmojiLegacy.ttf` with
  `ignore="true"` (a CBDT copy for renderers without COLRv1; the file isn't on
  the tablet), `NotoColorEmoji.ttf`, and `NotoColorEmojiFlags.ttf` (CBDT, flags
  only). Android's own text uses Samsung's.
- Zed 1.30.2 had the same cosmic-text, swash and fallback, so earlier releases
  most likely drew no emoji either. Zed 1.32 started recognizing color fonts
  from their tables instead of by the name `NotoColorEmoji`, which is why the
  flags font draws in 0.22.0.

## Solution

Load Android's system fonts as `ASystemFontIterator` lists them
([NDK font API](https://developer.android.com/ndk/reference/group/font),
`ndk::font::SystemFontIterator`), in its order, instead of reading the
`/system/fonts` folder, and leave out a font whose COLR table has no version 0
glyphs and which has no CBDT or sbix table. The check maps the file and reads
only its table directory and the COLR header:

```rust
let Some(colr) = face.table(ttf_parser::Tag::from_bytes(b"COLR")) else {
    return Ok(false);
};
// The header's second field counts the glyphs with version 0 layers.
Ok(version_0_glyphs == 0 && !has_table(b"CBDT") && !has_table(b"sbix"))
```

On the tablet the iterator lists 237 of the 275 files in `/system/fonts`, in
`fonts.xml` order; for CJK it lists Samsung's `SECCJK-Regular.ttc` and leaves
out `NotoSansCJK-Regular.ttc`. If it lists nothing, the app loads the folder
as before.

Since 0.23.0, which builds gpui unchanged from its own repository, the fonts
reach gpui through `PlatformTextSystem::add_fonts`, its public way to add a
font. That takes font data, not a path, so each listed file is mapped once
(`map_font_file`), checked through that mapping, and handed over as borrowed
data (`add_mapped_fonts`). The mappings are kept for as long as the app runs.
A mapped font costs memory only for the pages the text system reads, as it
did while fontdb mapped the files itself. The fonts of the home folder and
the runtime are added the same way (`font_files_in`, `add_font_files`).

## Why this works

With "Noto Color Emoji" left out, none of the families cosmic-text names
covers an emoji, so it tries every loaded font: emoji fonts (a PostScript name
containing "Emoji") first, and equals in load order (`FontMatchKey`'s ordering
in `cosmic-text/src/font/system.rs`). Android lists the vendor's emoji font
first, so on One UI that's `SamsungColorEmoji.ttf`, the font the rest of the
system uses.

A host test on 2026-12-12 loaded the tablet's three emoji fonts into gpui's
text system and asked it for the raster bounds of each glyph in `a😀🚀❤️✅🇹🇷`.
With all three loaded, 😀, 🚀, ❤️ and ✅ came from `NotoColorEmoji.ttf` with
empty bounds and the flag from `NotoColorEmojiFlags.ttf`, as on the tablet.
Without `NotoColorEmoji.ttf`, all five came from `SamsungColorEmoji.ttf` and
had bounds.

With 0.22.1 on the tablet (2026-12-12), emoji drew in color in Samsung's style
in the editor and the terminal. Listing and checking the fonts took 7.5–8 ms
once the files were cached, against 2.2–2.6 ms for the old folder scan.

## When it can go

When gpui's rasterizer draws COLR version 1, drop the check and keep loading
the fonts through the iterator.

## Failure mode if regressed

Emoji draw as blank cells while flags still draw. On a device whose only
emoji font with these glyphs is COLRv1, emoji stay blank: untested, since
whether the iterator lists fonts marked `ignore="true"`, such as
`NotoColorEmojiLegacy.ttf`, wasn't observable on the tablet.

## See also

- `BACKLOG.md`, "0.22.1 device checks", for the tablet checks.
