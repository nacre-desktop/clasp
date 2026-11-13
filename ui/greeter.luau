-- SPDX-License-Identifier: GPL-3.0-only
local ui = require("bead.ui")
local kit = require("bead.kit")
local t = require("./tokens")
local scale = math.clamp(ui.resolve_for_check(ui.bind("scale")), 0.75, 1.5)
local compact = ui.resolve_for_check(ui.bind("bead.viewport.width")) < 700
local focus = ui.resolve_for_check(ui.bind("focus"))
local hour, minute = ui.resolve_for_check(ui.bind("hour")), ui.resolve_for_check(ui.bind("minute"))
local period, date = ui.resolve_for_check(ui.bind("period")), string.upper(ui.resolve_for_check(ui.bind("date")))
local layout = ui.resolve_for_check(ui.bind("layout"))
local layout_count = ui.resolve_for_check(ui.bind("layout_count"))
local status = ui.resolve_for_check(ui.bind("status"))
local prompt = ui.resolve_for_check(ui.bind("prompt"))
local password_hint = prompt
if password_hint == "" or password_hint == "Username" then password_hint = "Password" end
local bullets = math.clamp(math.floor(ui.resolve_for_check(ui.bind("bullets"))), 0, 1024)
local username = ui.resolve_for_check(ui.bind("username"))
local visible = ui.resolve_for_check(ui.bind("visible_text"))
local session = ui.resolve_for_check(ui.bind("session_name"))
local sessions = ui.resolve_for_check(ui.bind("session_list"))
local picker = ui.resolve_for_check(ui.bind("picker"))
local caps = ui.resolve_for_check(ui.bind("caps"))
local can_restart, can_power = ui.resolve_for_check(ui.bind("can_restart")), ui.resolve_for_check(ui.bind("can_power"))
local g, s, gap = t.geometry, t.size, t.spacing
local clock = require("./clock")(hour, minute, period, date, scale, compact)
local controls = { id = "greeter-controls", width = compact and "100%" or math.min(g.controls_width * 1.35 * scale, 620),
    align = "center", gap = gap.sm * scale, fill = "surface", radius = g.panel_radius * scale, padding = gap.md * scale }
table.insert(controls, ui.Text { id = "greeter-status", text = status ~= "" and status or " ", width = "100%",
    height = s.status * scale * 1.6, family = t.family, font_size = s.status * scale,
    color = status ~= "" and "error" or "onSurfaceVariant", text_align = "center" })
table.insert(controls, kit.Button { id = "username", text = username ~= "" and username or "Username",
    width = "100%", height = g.pearl_height * scale, padding = gap.xs * scale, radius = t.radii.full,
    family = t.family, font_size = s.body * scale, fill = "surfaceContainerHigh", color = "onSurface",
    selected = focus == 4, selected_fill = "surfaceContainerHighest", border_color = focus == 4 and "primary" or "outlineVariant",
    border_width = focus == 4 and 2 or 1, aria_label = "Username; typed text is visible", on_activate = ui.action("submit") })
local secret_text = bullets > 0 and string.rep("•", bullets) or ""
table.insert(controls, kit.Button { id = "password-pearl", text = secret_text ~= "" and secret_text or (visible ~= "" and visible or password_hint),
    width = "100%", height = g.pearl_height * scale, padding = gap.xs * scale, radius = t.radii.full,
    family = t.family, font_size = s.body * scale, fill = "surfaceContainerHigh", color = "onSurface",
    selected = focus == 0, selected_fill = "surfaceContainerHighest", border_color = focus == 0 and "primary" or "outlineVariant",
    border_width = focus == 0 and 2 or 1, aria_label = "Password entry; secret text is masked", on_activate = ui.action("submit") })
table.insert(controls, ui.Text { id = "caps-lock", text = caps and "CAPS LOCK" or " ", width = "100%",
    height = s.status * scale * 1.6, family = t.family, font_size = s.status * scale, color = "onSurface", text_align = "center" })
local options = { id = "greeter-options", width = "100%", height = g.action_height * scale,
    align = "center", justify = layout_count > 1 and "space-between" or "center", gap = gap.sm * scale }
if layout_count > 1 then table.insert(options, kit.Button { id = "layout-toggle", text = layout .. " · F12", width = "48%", height = g.action_height * scale,
    family = t.family, font_size = s.status * scale, color = "onSurface", fill = "surfaceContainerHigh",
    radius = t.radii.full, padding = gap.sm * scale, selected = focus == 1,
    selected_fill = "surfaceContainerHighest", border_color = focus == 1 and "primary" or "outlineVariant",
    border_width = focus == 1 and 2 or 1, aria_label = "Keyboard layout " .. layout .. ". Press F12 to switch.", on_activate = ui.action("layout_next") }) end
table.insert(options, kit.Button { id = "session-picker", text = session .. " · Tab", width = layout_count > 1 and "48%" or "100%", height = g.action_height * scale,
        family = t.family, font_size = s.status * scale, color = "onSurface", fill = "surfaceContainerHigh",
        radius = t.radii.full, padding = gap.sm * scale, selected = focus == 5,
        selected_fill = "surfaceContainerHighest", aria_label = "Session: " .. session .. ". Tab cycles choices.", on_activate = ui.action("pick_session") })
table.insert(controls, ui.Row(options))
if picker then
    table.insert(controls, ui.Text { id = "session-list", text = sessions, width = "100%",
        height = g.action_height * 3 * scale, family = t.family, font_size = s.body * scale,
        color = "onSurface", text_align = "center" })
end
if can_restart or can_power then
    local actions = { id = "power-controls", width = "100%", height = g.action_height * scale,
        align = "center", justify = "center", gap = gap.sm * scale }
    if can_restart then table.insert(actions, kit.Button { id = "restart", text = "Restart", width = "48%",
        height = g.action_height * scale, family = t.family, font_size = s.status * scale,
        color = "onSurface", fill = "surfaceContainerHigh", radius = t.radii.full, padding = gap.sm * scale,
        selected = focus == 2, selected_fill = "surfaceContainerHighest", aria_label = "Restart", on_activate = ui.action("restart") }) end
    if can_power then table.insert(actions, kit.Button { id = "poweroff", text = "Power off", width = "48%",
        height = g.action_height * scale, family = t.family, font_size = s.status * scale,
        color = "onSurface", fill = "surfaceContainerHigh", radius = t.radii.full, padding = gap.sm * scale,
        selected = focus == 3, selected_fill = "surfaceContainerHighest", aria_label = "Power off", on_activate = ui.action("poweroff") }) end
    table.insert(controls, ui.Row(actions))
end
return ui.Box { id = "greeter-frame", width = "100%", height = "100%", clock,
    ui.Column { id = "greeter-lower-bar", position = "absolute", left = 0, bottom = tostring(g.auth_bottom * 100) .. "%",
        width = "100%", align = "center", ui.Column(controls) } }
