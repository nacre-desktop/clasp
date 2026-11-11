-- SPDX-License-Identifier: GPL-3.0-only
local ui = require("bead.ui")
local kit = require("bead.kit")
local t = require("./tokens")

local scale = math.clamp(ui.resolve_for_check(ui.bind("scale")), 0.75, 1.5)
local compact = ui.resolve_for_check(ui.bind("bead.viewport.width")) < 700
local active = ui.resolve_for_check(ui.bind("active"))
local focus = ui.resolve_for_check(ui.bind("focus"))
local bullets = math.clamp(math.floor(ui.resolve_for_check(ui.bind("bullets"))), 0, 1024)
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

local clock = require("./clock")(hour, minute, period, date, scale, compact)

local root = {
    id = "lock-frame",
    width = "100%",
    height = "100%",
}
table.insert(root, clock)

if active then
    local normalized_prompt = string.gsub(prompt, "^%s*(.-)%s*$", "%1")
    local plain_password_prompt = normalized_prompt == "Password:" or normalized_prompt == "Password"
    local field_text = bullets > 0 and string.rep("•", bullets)
        or (plain_password_prompt and "Enter your password  →" or prompt)
    local controls = {
        id = "auth-controls",
        width = compact and "100%" or math.min(g.pearl_width * scale, 620),
        align = "center",
        gap = spacing.sm * scale,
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
        radius = g.panel_radius * scale,
        family = t.family,
        font_size = s.body * scale,
        fill = "surfaceContainer",
        color = bullets > 0 and "onSurface" or "onSurfaceVariant",
        text_align = "center",
        selected = focus == 0,
        selected_fill = "surfaceContainer",
        border_color = focus == 0 and "primary" or "outlineVariant",
        border_width = 1,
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
        ui.Row {
            id = "mode-icons",
            width = g.mode_width * scale,
            height = t.geometry.action_height * scale,
            align = "center",
            justify = "center",
            gap = spacing.sm * scale,
            ui.Text {
                id = "mode",
                text = string.lower(mode),
                width = s.body * scale * 2,
                height = s.body * scale * 1.5,
                family = t.symbol_family,
                font_size = s.body * scale,
                color = "primary",
                text_align = "center",
            },
            ui.Text {
                id = "lock-icon",
                text = "lock",
                width = s.body * scale * 2,
                height = s.body * scale * 1.5,
                family = t.symbol_family,
                font_size = s.body * scale,
                color = "primary",
                text_align = "center",
            },
        },
        kit.Button {
            id = "layout-toggle",
            text = layout .. "  ·  F12",
            width = g.mode_width * scale,
            height = t.geometry.action_height * scale,
            family = t.family,
            font_size = s.status * scale,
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
