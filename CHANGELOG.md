# xlsx-intact 0.3.0

Create named Excel tables, add graphics to existing reports and update
chart ranges while preserving untouched workbook parts.

## Changes

- Read, create and style named tables. Append one row, append batches
  atomically or update by key. Filter and totals ranges travel with the table.
- Read and change the theme palette. Embed PNG and JPEG images, place
  shapes and Forms buttons, and add grouped sparklines.
- Create classic and ChartEx charts. Read series sources, change chart
  titles and refresh ranges and caches explicitly.
- Stage related parts together and check their combined size before saving.
  A failed save leaves pending edits available for retry.

## Compatibility

Rust 1.88 or later. The optional derive macro stays at 0.2.0.
Existing header-based tables and row derives keep their APIs. Use
`xlsx-intact = "0.3"` for the new workbook features.

Chart sources must have known values. Table growth requires free space.
Complex filter and formula translations are outside this release.
Region maps have a compatibility fallback. Native rendering remains
unverified. See the [examples and support matrix](https://github.com/senolbasyigit/xlsx-intact/blob/v0.3.0/README.md#named-excel-tables-and-charts)
for details.
