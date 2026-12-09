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
-- The form wears the lock's styles: smoked-glass fields and chips with a thin hairline, the primary ring on focus.
local function pill(p, index)
    p.height, p.radius, p.padding = g.action_height * scale, t.radii.full, gap.md * scale
    p.family, p.font_size, p.color, p.text_align = t.family, s.status * scale, "onSurface", "center"
    p.fill, p.hover_fill, p.selected_fill = ui.alpha("surface", .84), ui.alpha("surface", .84), ui.alpha("surface", .84)
    p.press_scale, p.border_width = 1, focus == index and 2 or 1
    p.border_color = focus == index and "primary" or ui.alpha("onSurface", .14)
    return kit.Button(p)
end
local function field(p, index)
    -- Bead draws the text from the top of the content box, so the box is one line tall (1.35 em, as the kit's
    -- label boxes) and the vertical padding centres it; an equal padding all round clipped the line.
    local line = math.ceil(s.body * scale * 1.35)
    local pad = (g.field_height * scale - line) / 2
    p.width, p.height, p.radius, p.padding = "100%", g.field_height * scale, t.radii.full, 0
    p.padding_left, p.padding_right, p.padding_top, p.padding_bottom = gap.xl * scale, gap.xl * scale, pad, pad
    p.family, p.font_size, p.color, p.text_align = t.family, s.body * scale, "onSurface", "left"
    p.fill, p.hover_fill, p.selected_fill = ui.alpha("surface", .82), ui.alpha("surface", .82), ui.alpha("surface", .82)
    p.press_scale, p.on_activate, p.border_width = 1, ui.action("submit"), focus == index and 2 or 1
    p.border_color = focus == index and "primary" or ui.alpha("onSurface", .09)
    return kit.Button(p)
end
local controls = { id = "greeter-controls", width = compact and "100%" or math.min(g.controls_width * 1.35 * scale, 620),
    align = "center", gap = gap.sm * scale, fill = ui.alpha("surface", .72), radius = g.panel_radius * scale,
    border_color = ui.alpha("onSurface", .09), border_width = 1, padding = gap.lg * scale }
table.insert(controls, ui.Text { id = "greeter-status", text = status ~= "" and status or " ", width = "100%",
    height = s.status * scale * 1.6, family = t.family, font_size = s.status * scale,
    color = status ~= "" and "error" or "onSurfaceVariant", text_align = "center" })
table.insert(controls, field({ id = "username", text = username ~= "" and username or "Username",
    aria_label = "Username; typed text is visible" }, 4))
local secret_text = bullets > 0 and string.rep("•", bullets) or ""
table.insert(controls, field({ id = "password-pearl", text = secret_text ~= "" and secret_text or (visible ~= "" and visible or password_hint),
    aria_label = "Password entry; secret text is masked" }, 0))
table.insert(controls, ui.Text { id = "caps-lock", text = caps and "CAPS LOCK" or " ", width = "100%",
    height = s.status * scale * 1.6, family = t.family, font_size = s.status * scale, color = "onSurface", text_align = "center" })
local options = { id = "greeter-options", width = "100%", height = g.action_height * scale,
    align = "center", justify = layout_count > 1 and "space-between" or "center", gap = gap.sm * scale }
if layout_count > 1 then table.insert(options, pill({ id = "layout-toggle", text = layout .. " · F12", width = "48%",
    aria_label = "Keyboard layout " .. layout .. ". Press F12 to switch.", on_activate = ui.action("layout_next") }, 1)) end
table.insert(options, pill({ id = "session-picker", text = session .. " · Tab", width = layout_count > 1 and "48%" or "100%",
    aria_label = "Session: " .. session .. ". Tab cycles choices.", on_activate = ui.action("pick_session") }, 5))
table.insert(controls, ui.Row(options))
if picker then
    -- One row per session; the chosen one (the model marks it "→ ") is filled and ringed.
    local list = { id = "session-list", width = "100%", gap = gap.xs * scale }
    for i, line in string.split(sessions, "\n") do
        local chosen = string.sub(line, 1, 4) == "→ "
        table.insert(list, ui.Row { id = "session-row-" .. i, width = "100%", height = g.action_height * 0.7 * scale,
            align = "center", justify = "center", radius = t.radii.full,
            fill = chosen and "primaryContainer" or "transparent",
            border_color = "primary", border_width = chosen and 1 or 0,
            ui.Text { id = "session-name-" .. i, text = chosen and string.sub(line, 5) or line, width = "100%",
                height = s.body * scale * 1.4, family = t.family, font_size = s.body * scale,
                font_weight = chosen and 600 or 400, color = chosen and "onSurface" or "onSurfaceVariant",
                text_align = "center" } })
    end
    table.insert(controls, ui.Column(list))
end
if can_restart or can_power then
    local actions = { id = "power-controls", width = "100%", height = g.action_height * scale,
        align = "center", justify = "center", gap = gap.sm * scale }
    if can_restart then table.insert(actions, pill({ id = "restart", text = "Restart", width = "48%", aria_label = "Restart",
        on_activate = ui.action("restart") }, 2)) end
    if can_power then table.insert(actions, pill({ id = "poweroff", text = "Power off", width = "48%", aria_label = "Power off",
        on_activate = ui.action("poweroff") }, 3)) end
    table.insert(controls, ui.Row(actions))
end
return ui.Box { id = "greeter-frame", width = "100%", height = "100%", clock,
    ui.Column { id = "greeter-lower-bar", position = "absolute", left = 0, bottom = tostring(g.auth_bottom * 100) .. "%",
        width = "100%", align = "center", ui.Column(controls) } }
