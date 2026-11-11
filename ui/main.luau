-- SPDX-License-Identifier: GPL-3.0-only
local ui = require("bead.ui")
local kit = require("bead.kit")
local t = require("./tokens")

local scale = math.clamp(ui.resolve_for_check(ui.bind("scale")), 0.75, 1.5)
local compact = ui.resolve_for_check(ui.bind("bead.viewport.width")) < 700
local active = ui.resolve_for_check(ui.bind("active"))
local focus = ui.resolve_for_check(ui.bind("focus"))
local bullets = math.clamp(math.floor(ui.resolve_for_check(ui.bind("bullets"))), 0, 1024)
local clock_scale = scale * (compact and 0.8 or 1)
local hour = ui.resolve_for_check(ui.bind("hour"))
local minute = ui.resolve_for_check(ui.bind("minute"))
local period = ui.resolve_for_check(ui.bind("period"))
local layout = ui.resolve_for_check(ui.bind("layout"))
local date = string.upper(ui.resolve_for_check(ui.bind("date")))
local prompt = ui.resolve_for_check(ui.bind("prompt"))
local status = ui.resolve_for_check(ui.bind("status"))
local caps = ui.resolve_for_check(ui.bind("caps"))
local mode = ui.resolve_for_check(ui.bind("mode"))
local can_restart = ui.resolve_for_check(ui.bind("can_restart"))
local can_power = ui.resolve_for_check(ui.bind("can_power"))
local g = t.geometry
local s = t.size
local spacing = t.spacing

local time = ui.Row {
    id = "clock-digits",
    width = "100%",
    height = math.max(s.hour, s.minute + s.period + spacing.xs) * clock_scale * 1.25,
    align = "center",
    justify = "center",
    gap = spacing.xs * clock_scale,
    ui.Text {
        id = "hour",
        text = hour,
        width = g.hour_width * clock_scale,
        height = s.hour * clock_scale * 1.25,
        family = t.family,
        font_size = s.hour * clock_scale,
        color = "primary",
        text_align = "right",
    },
    ui.Column {
        id = "minute-stack",
        width = g.minute_width * clock_scale,
        height = (s.minute + s.period + spacing.xs) * clock_scale,
        align = "start",
        justify = "center",
        ui.Text {
            id = "minute",
            text = minute,
            width = "100%",
            height = s.minute * clock_scale * 1.2,
            family = t.family,
            font_size = s.minute * clock_scale,
            color = "primary",
        },
        ui.Text {
            id = "period",
            text = period,
            width = "100%",
            height = s.period * clock_scale * 1.3,
            family = t.family,
            font_size = s.period * clock_scale,
            color = "onSurface",
        },
    },
}

local clock = ui.Column {
    id = "clock-anchor",
    position = "absolute",
    left = 0,
    top = tostring((compact and g.compact_clock_top or g.clock_top) * 100) .. "%",
    width = "100%",
    height = tostring((compact and g.compact_clock_height or g.clock_height) * 100) .. "%",
    align = "center",
    justify = "center",
    ui.Column {
        id = "clock-surface",
        width = compact and "100%" or math.min(g.clock_width * scale, 620),
        height = "100%",
        align = "center",
        justify = "center",
        gap = spacing.md * scale,
        padding = spacing.md * scale,
        fill = "surface",
        radius = t.radii.medium * scale,
        time,
        ui.Text {
            id = "date",
            text = date,
            width = "100%",
            height = s.date * scale * 1.5,
            family = t.family,
            font_size = s.date * scale,
            color = "onSurface",
            text_align = "center",
        },
    },
}

local root = {
    id = "lock-frame",
    width = "100%",
    height = "100%",
}
table.insert(root, clock)

if active then
    local field_text = bullets > 0 and string.rep("•", bullets) or prompt
    local controls = {
        id = "auth-controls",
        width = compact and "100%" or math.min(g.pearl_width * 1.25 * scale, 620),
        align = "center",
        gap = spacing.sm * scale,
        fill = "surface",
        radius = g.panel_radius * scale,
        padding = spacing.md * scale,
    }
    table.insert(controls, ui.Text {
        id = "auth-status",
        text = status ~= "" and status or " ",
        width = "100%",
        height = s.status * scale * 1.6,
        family = t.family,
        font_size = s.status * scale,
        color = status ~= "" and "error" or "onSurfaceVariant",
        text_align = "center",
    })
    table.insert(controls, kit.Button {
        id = "password-pearl",
        text = field_text,
        width = "100%",
        height = g.pearl_height * scale,
        padding = spacing.md * scale,
        radius = t.radii.full,
        family = t.family,
        font_size = s.body * scale,
        fill = "surfaceContainerHigh",
        color = bullets > 0 and "onSurface" or "onSurfaceVariant",
        selected = focus == 0,
        selected_fill = "surfaceContainerHighest",
        border_color = focus == 0 and "primary" or "outlineVariant",
        border_width = focus == 0 and 2 or 1,
        aria_label = "Password entry; secret text is never displayed",
        on_activate = ui.action("submit"),
    })
    table.insert(controls, ui.Text {
        id = "caps-lock",
        text = caps and "CAPS LOCK" or " ",
        width = "100%",
        height = s.status * scale * 1.6,
        family = t.family,
        font_size = s.status * scale,
        color = "onSurface",
        text_align = "center",
    })
    table.insert(controls, ui.Row {
        id = "mode-layout",
        width = "100%",
        height = t.geometry.action_height * scale,
        align = "center",
        justify = "space-between",
        gap = spacing.sm * scale,
        ui.Text {
            id = "mode",
            text = string.lower(mode),
            width = g.mode_width * scale,
            height = s.body * scale * 1.5,
            family = t.family,
            font_size = s.body * scale,
            color = "primary",
        },
        kit.Button {
            id = "layout-toggle",
            text = layout .. "  ·  F12",
            height = t.geometry.action_height * scale,
            selected = focus == 1,
            selected_fill = "primaryContainer",
            aria_label = "Keyboard layout " .. layout .. ". Press F12 to switch.",
            on_activate = ui.action("layout_next"),
        },
    })
    if can_restart or can_power then
        local power = {
            id = "power-controls",
            width = "100%",
            height = t.geometry.action_height * scale,
            align = "center",
            justify = "center",
            gap = spacing.sm * scale,
        }
        if can_restart then
            table.insert(power, kit.Button {
                id = "restart",
                text = "Restart",
                height = t.geometry.action_height * scale,
                selected = focus == 2,
                selected_fill = "primaryContainer",
                aria_label = "Restart computer; press Enter twice to confirm",
                on_activate = ui.action("restart"),
            })
        end
        if can_power then
            table.insert(power, kit.Button {
                id = "poweroff",
                text = "Power off",
                height = t.geometry.action_height * scale,
                selected = focus == 3,
                selected_fill = "primaryContainer",
                aria_label = "Power off; press Enter twice to confirm",
                on_activate = ui.action("poweroff"),
            })
        end
        table.insert(controls, ui.Row(power))
    end
    local lower = {
        id = "lower-lock-bar",
        position = "absolute",
        left = 0,
        bottom = tostring(g.auth_bottom * 100) .. "%",
        width = "100%",
        align = "center",
    }
    table.insert(lower, ui.Column(controls))
    table.insert(root, ui.Column(lower))
end

return ui.Box(root)
