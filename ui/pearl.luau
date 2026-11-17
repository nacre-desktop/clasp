-- SPDX-License-Identifier: GPL-3.0-only
-- The seed pearl: the one place its recipe lives. Shell's kit recipe replaces the stops when it ships.
local ui = require("bead.ui")
-- Layers back to front. Each radius is the CSS farthest-corner reach of its centre, as a fraction of the box.
local function layer(cx, cy, r, stops) return { cx = cx, cy = cy, rx = r, ry = r, stops = stops } end
local RECIPE = {
    layer(.5, .46, .736, { { 0, { 241, 235, 240, 255 } }, { .5, { 230, 222, 231, 255 } }, { .82, { 201, 191, 208, 255 } }, { 1, { 157, 146, 166, 255 } } }),
    layer(.2, .76, 1.103, { { 0, { 191, 233, 217, 140 } }, { .38, { 191, 233, 217, 0 } } }),
    layer(.74, .8, 1.09, { { 0, { 243, 199, 215, 217 } }, { .44, { 243, 199, 215, 0 } } }),
    layer(.33, .27, .991, { { 0, { 255, 255, 255, 255 } }, { .07, { 255, 255, 255, 230 } }, { .26, { 255, 255, 255, 0 } } }),
}
-- `size` in px; `ring` adds the thin light rim the field's pearl wears.
return function(id, size, ring)
    return ui.Box {
        id = id, width = size, height = size, radius = size / 2, fill = "transparent", radial = RECIPE,
        border_color = ring and { 255, 255, 255, 64 } or nil, border_width = ring and 1 or nil,
    }
end
