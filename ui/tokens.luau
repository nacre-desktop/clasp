-- SPDX-License-Identifier: GPL-3.0-only
-- Clasp lock type scale follows the existing Nacre Hyprlock arrangement.
-- Spacing and corner radii come from Bead's shared Orient-aware kit tokens.
local kit = require("bead.kit")
return {
    family = "IBM Plex Sans",
    symbol_family = "Material Symbols Rounded",
    spacing = kit.tokens.spacing,
    radii = kit.tokens.radii,
    size = {
        hour = 70,
        minute = 38,
        period = 17,
        date = 13,
        body = 16,
        status = 14,
    },
    geometry = {
        hour_width = 96,
        minute_width = 78,
        clock_top = 0.14,
        clock_height = 0.28,
        compact_clock_top = 0.04,
        compact_clock_height = 0.32,
        auth_bottom = 0.07,
        clock_width = 366,
        pearl_width = 163,
        pearl_height = 29,
        action_height = 44,
        mode_width = 128,
        panel_radius = 14,
    },
}
