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
        hour = 68,
        minute = 34,
        period = 17,
        date = 13,
        body = 16,
        status = 14,
    },
    geometry = {
        hour_width = 96,
        minute_width = 78,
        clock_left = -20,
        clock_top = 0.115,
        clock_height = 0.28,
        minute_stack_y_offset = 9,
        clock_text_shadow_blur = 1,
        clock_text_shadow_alpha = 0.8,
        compact_clock_top = 0.04,
        compact_clock_height = 0.32,
        auth_bottom = 0.07,
        clock_width = 366,
        controls_width = 366,
        field_height = 52,
        action_height = 44,
        panel_radius = 14,
    },
}
