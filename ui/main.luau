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
    local plain_password_prompt = normalized_prompt == ""
        or normalized_prompt == "Password:" or normalized_prompt == "Password"
    local bullet_text = string.rep("● ", bullets)
    if bullets > 0 then bullet_text = string.sub(bullet_text, 1, -4) end
    local field_text = bullets > 0 and bullet_text
        or (plain_password_prompt and "Enter your password  →" or prompt)
    local controls = {
        id = "auth-controls",
        position = "absolute",
        left = g.auth_offset * scale,
        top = g.auth_offset * scale,
        width = "100%",
        height = "100%",
    }
    table.insert(controls, ui.Text {
        id = "auth-status",
        position = "absolute",
        left = 0,
        top = tostring(g.status_top * 100) .. "%",
        text = status ~= "" and status or " ",
        width = "100%",
        height = s.status * scale * 1.6,
        family = t.family,
        font_size = s.status * scale,
        color = status ~= "" and "error" or "onSurfaceVariant",
        text_align = "center",
    })
    table.insert(controls, ui.Row {
        id = "password-pearl-position",
        position = "absolute",
        left = 0,
        top = tostring(g.pearl_top * 100) .. "%",
        width = "100%",
        height = g.pearl_height * scale,
        align = "center",
        justify = "center",
        kit.Button {
            id = "password-pearl",
            text = field_text,
            width = g.pearl_width * scale,
            height = g.pearl_height * scale,
            padding = 0,
            padding_left = spacing.xs * scale,
            padding_right = spacing.xs * scale,
            padding_top = 0,
            padding_bottom = 0,
            radius = g.panel_radius * scale,
            family = t.family,
            font_size = (bullets > 0 and s.bullet or (plain_password_prompt and s.prompt or s.body)) * scale,
            fill = ui.alpha("surfaceContainer", 0.69),
            color = "onSurface",
            text_align = "center",
            selected = focus == 0,
            selected_fill = ui.alpha("surfaceContainer", 0.69),
            border_color = focus == 0 and ui.alpha("primary", 0.31) or "outlineVariant",
            border_width = 1,
            aria_label = "Password entry; secret text is never displayed",
            on_activate = ui.action("submit"),
        },
    })
    table.insert(controls, ui.Text {
        id = "caps-lock",
        position = "absolute",
        left = 0,
        top = tostring(g.caps_top * 100) .. "%",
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
        position = "absolute",
        left = 0,
        bottom = tostring(g.actions_bottom * 100) .. "%",
        width = "100%",
        height = t.geometry.action_height * scale,
        align = "center",
        justify = "center",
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
                width = g.mode_icon_width * scale,
                height = s.body * scale * 1.5,
                family = t.symbol_family,
                font_size = s.body * scale,
                color = "primary",
                text_align = "center",
            },
            ui.Text {
                id = "lock-icon",
                text = "lock",
                width = g.mode_icon_width * scale,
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
            position = "absolute",
            top = 0,
            right = g.layout_right * scale,
            width = g.layout_width * scale,
            height = t.geometry.action_height * scale,
            family = t.family,
            font_size = s.status * scale,
            selected = focus == 1,
            selected_fill = "primaryContainer",
            border_color = focus == 1 and "primary" or "outlineVariant",
            border_width = focus == 1 and 1 or 0.5,
            aria_label = "Keyboard layout " .. layout .. ". Press F12 to switch.",
            on_activate = ui.action("layout_next"),
        },
    })
    if can_restart or can_power then
        local power = {
            id = "power-controls",
            position = "absolute",
            left = 0,
            bottom = tostring(g.power_bottom * 100) .. "%",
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
    table.insert(root, ui.Box(controls))
end

return ui.Box(root)
