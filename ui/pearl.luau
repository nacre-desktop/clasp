-- SPDX-License-Identifier: GPL-3.0-only
-- The pearl: the one place its recipe lives. Values from nacre shell/bar/pearl.luau (60ca172a7); the rims follow the palette.
local ui = require("bead.ui")
-- Layers back to front. Each radius is the CSS farthest-corner reach of its centre, as a fraction of the box.
local function layer(cx, cy, r, stops) return { cx = cx, cy = cy, rx = r, ry = r, stops = stops } end
local RECIPE = {
    layer(.5, .46, .736, { { 0, { 241, 235, 240, 255 } }, { .5, { 230, 222, 231, 255 } }, { .82, { 201, 191, 208, 255 } }, { 1, { 157, 146, 166, 255 } } }),
    layer(.2, .76, 1.1, { { 0, ui.alpha("orientMint", .55) }, { .38, ui.alpha("orientMint", 0) } }),
    layer(.74, .8, 1.09, { { 0, ui.alpha("orientRose", .85) }, { .44, ui.alpha("orientRose", 0) } }),
    layer(.33, .27, .991, { { 0, { 255, 255, 255, 255 } }, { .07, { 255, 255, 255, 230 } }, { .26, { 255, 255, 255, 0 } } }),
}
-- `size` in px; `ring`: true for the thin light rim the field's pearl wears, or a colour for a rim in that colour.
return function(id, size, ring)
    return ui.Box {
        id = id, width = size, height = size, radius = size / 2, fill = "transparent", radial = RECIPE,
        border_color = ring == true and { 255, 255, 255, 64 } or ring or nil, border_width = ring and 1 or nil,
    }
end
