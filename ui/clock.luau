-- SPDX-License-Identifier: GPL-3.0-only
-- Shared clock tree so lock and greeter render the same Nacre-shaped digits.
local ui = require("bead.ui")
local t = require("./tokens")
return function(hour, minute, period, date, scale, compact)
    local g, s, spacing = t.geometry, t.size, t.spacing
    local clock_scale = scale * (compact and 0.8 or 1)
    local time = ui.Row {
        id = "clock-digits",
        width = "100%",
        height = math.max(s.hour, s.minute + s.period + spacing.xs) * clock_scale * 1.25,
        align = "center",
        justify = "center",
        gap = spacing.xs * clock_scale,
        ui.Text { id = "hour", text = hour, width = g.hour_width * clock_scale,
            height = s.hour * clock_scale * 1.25, family = t.family, font_size = s.hour * clock_scale,
            color = "primary", text_align = "right" },
        ui.Column {
            id = "minute-stack", width = g.minute_width * clock_scale,
            height = (s.minute + s.period + spacing.xs) * clock_scale,
            align = "start", justify = "center",
            ui.Text { id = "minute", text = minute, width = "100%",
                height = s.minute * clock_scale * 1.2, family = t.family,
                font_size = s.minute * clock_scale, color = "primary" },
            ui.Text { id = "period", text = period, width = "100%",
                height = s.period * clock_scale * 1.3, family = t.family,
                font_size = s.period * clock_scale, color = "onSurface" },
        },
    }
    return ui.Column {
        id = "clock-anchor", position = "absolute", left = 0,
        top = tostring((compact and g.compact_clock_top or g.clock_top) * 100) .. "%",
        width = "100%", height = tostring((compact and g.compact_clock_height or g.clock_height) * 100) .. "%",
        align = "center", justify = "center",
        ui.Column {
            id = "clock-surface", width = compact and "100%" or math.min(g.clock_width * scale, 620),
            height = "100%", align = "center", justify = "center", gap = spacing.md * scale,
            padding = spacing.md * scale, fill = "surface", radius = t.radii.medium * scale,
            time,
            ui.Text { id = "date", text = string.upper(date), width = "100%",
                height = s.date * scale * 1.5, family = t.family, font_size = s.date * scale,
                color = "onSurface", text_align = "center" },
        },
    }
end
