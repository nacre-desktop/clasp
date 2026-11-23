-- SPDX-License-Identifier: GPL-3.0-only
-- The lock's v6 look ("Lacquer and inlay"). Sizes are logical px (the design's 1440x900 board x 4/3); Rust
-- renders this view at its logical size and scales the raster;
-- colours are palette token keys only. The veil and wallpaper are drawn by Rust beneath this view.
local ui = require("bead.ui")
local kit = require("bead.kit")
local pearl = require("./pearl")
local t = require("./tokens")

local function get(name) return ui.resolve_for_check(ui.bind(name)) end
local active, awake, wrong, light, caps = get("active"), get("awake"), get("wrong"), get("light"), get("caps")
local checking = get("checking")
local focus, layout, layout_count = get("focus"), get("layout"), get("layout_count")
local shown = math.clamp(math.floor(get("bullets")), 0, 1024)
local seeds = math.min(shown, 20)
local family, display, dweight = get("family"), get("display"), get("display_weight")
local minute, period, date = get("minute"), get("period"), get("date")
local time = tostring(tonumber(get("hour")) or get("hour")) .. ":" .. minute
local prompt = string.gsub(get("prompt"), "^%s*(.-)%s*$", "%1")
local label = (prompt == "" or prompt == "Password:" or prompt == "Password") and "Password" or prompt
local status = get("status")
local can_restart, can_power = get("can_restart"), get("can_power")

local second = not active
local cs = get("bead.viewport.width") < 700 and 0.6 or 1
local function measure(str, family, size, weight) return str == "" and 0 or ui.text_width(str, family, size, weight) end
local function text(id, str, size, weight, color, p)
    p = p or {}
    p.id, p.text, p.family, p.font_size, p.font_weight, p.color = id, str, p.family or family, size, weight, color
    p.width = p.width or measure(str, p.family, size, weight) + 2
    p.height = p.height or size * 1.3
    return ui.Text(p)
end

local root = { id = "lock-frame", width = "100%", height = "100%" }

-- The corner: layout code, restart, power off, 59 px pills in the bottom right.
local function pill(id, index, icon, aria, action, code)
    local w = 59
    local face = ui.Text { id = id .. "-icon", text = icon, width = 21, height = 28, family = t.symbol_family,
        font_size = 21, color = "icon", text_align = "center" }
    if code then
        w = (32 + 21 + 8) + measure(code, family, 16, 500)
        face = ui.Row { id = id .. "-face", align = "center", gap = 8, face, text(id .. "-code", code, 16, 500, "ink") }
    end
    return kit.Button {
        id = id, width = w, height = 59, padding = 0, radius = 29.5, press_scale = 1,
        fill = ui.alpha("surface", .84), hover_fill = ui.alpha("surface", .84),
        border_color = focus == index and "primary" or ui.alpha("ink", .14), border_width = (focus == index and 2 or 1),
        aria_label = aria, on_activate = ui.action(action),
        ui.Row { id = id .. "-body", width = "100%", height = "100%", align = "center", justify = "center", face },
    }, w
end
local corner = { id = "corner", position = "absolute", right = 37, bottom = 35, height = 59, align = "center", gap = 11 }
local width, count = 0, 0
local function add(button, w)
    table.insert(corner, button)
    width, count = width + w, count + 1
end
if layout_count > 1 then
    local code = string.match(layout, "%((%u%u)%)") or string.upper(string.sub(layout, 1, 2))
    add(pill("layout-toggle", 1, "keyboard", "Keyboard layout " .. layout .. ". Press F12 to switch.", "layout_next", code))
end
if can_restart then add(pill("restart", 2, "restart_alt", "Restart computer; press Enter twice to confirm", "restart")) end
if can_power then add(pill("poweroff", 3, "power_settings_new", "Power off; press Enter twice to confirm", "poweroff")) end
if count > 0 then
    corner.width = width + (count - 1) * 11
    table.insert(root, ui.Row(corner))
end

-- The clock and date: offset left, or centred on a second output.
local size = (second and 160 or 235) * cs
table.insert(root, ui.Column {
    id = "clock", position = "absolute", left = second and 0 or "8%", top = second and "30%" or "21%",
    width = second and "100%" or nil, align = second and "center" or "start", gap = (second and 21 or 17.5) * cs,
    ui.Row {
        id = "clock-digits", width = second and "100%" or nil, height = size * 0.9, align = "start",
        justify = second and "center" or nil, gap = 19 * cs - 0.06 * size, -- less the glyph's side bearing
        -- CSS line-height .9: the glyphs sit .305 em above where Bead's 1.4 em line puts them.
        text("time", time, size, dweight, "ink", { family = display, translate_y = -0.305 * size }),
        ui.Column { id = "period-slot", padding_top = 21 * cs, text("period", period, 29 * cs, 400, "primary") },
    },
    ui.Row { id = "date-row", width = second and "100%" or nil, justify = second and "center" or nil,
        padding_left = second and 0 or 8 * cs, text("date", date, 27 * cs, 400, "ink") },
})
if second then
    table.insert(root, text("locked-note", "Locked. Unlock on the main screen.", 17, 500, "ink2",
        { position = "absolute", left = 0, bottom = "12%", width = "100%", text_align = "center" }))
    return ui.Box(root)
end

-- The field: a pearl alone at rest; grown with a thread, one seed per character and a caret once a key is pressed.
local field_w = awake and (75 + (496 - 75) * get("grow")) or 75
local area_w = (field_w - 78)
local body = { id = "field-body", width = "100%", height = "100%", align = "center",
    justify = awake and "start" or "center", gap = 16, padding_left = awake and 19 or 0,
    pearl("pearl", 19, true) }
if awake and area_w >= 14 then
    -- Early in the grow the seeds outrun the thread and touch: Bead refuses a negative gap (C0053).
    local gap = math.clamp((area_w - 12 * seeds - 3) / math.max(seeds, 1), 0, 15)
    local row = { id = "seeds", position = "absolute", left = 0, top = 0, height = 27, align = "center", gap = gap }
    for i = 1, seeds do
        local grown = i == seeds and get("seed") or 1
        table.insert(row, ui.Row { id = "seed-" .. i, width = 12, height = 12, align = "center", justify = "center",
            wrong and ui.Box { id = "knot", width = 8, height = 8, radius = 4, fill = "signal" }
                -- Light mode: the pale pearl meets the pale field at about 2.6:1, so an ink rim keeps each seed >= 3:1 (WCAG 1.4.11).
                or pearl("pearl", 12 * grown, light and ui.alpha("ink", .55)) })
    end
    if not wrong then
        table.insert(row, ui.Box { id = "caret", width = 3, height = 27, radius = 1.5, fill = "ink" })
    end
    table.insert(body, ui.Box { id = "seeds-area", width = area_w, height = 27,
        ui.Box { id = "thread", position = "absolute", left = 0, top = 13, width = area_w, height = 1,
            fill = "transparent", radial = { { cx = 0, cy = .5, rx = 1, ry = 4, stops = {
                { 0, ui.alpha("orientRose", .7) }, { .333, ui.alpha("orientLilac", .7) },
                { .667, ui.alpha("orientIce", .55) }, { 1, ui.alpha("orientMint", .2) } } } } },
        ui.Row(row) })
end
local field = kit.Button {
    id = "password-pearl", width = field_w, height = 75, padding = 0, radius = 37.5,
    translate_x = get("shake"), press_scale = 1,
    fill = ui.alpha("surface", light and (awake and .90 or .84) or .82),
    hover_fill = ui.alpha("surface", light and (awake and .90 or .84) or .82),
    border_color = wrong and "signal" or ui.alpha("ink", .09), border_width = (wrong and 2 or 1),
    aria_label = "Password entry; secret text is never displayed", on_activate = ui.action("submit"),
    ui.Row(body),
}

-- Beneath the field: the message, the label ("Type to unlock" at rest) and the Caps Lock chip.
local meta = { id = "meta", position = "absolute", left = 0, top = (75 + 16), width = "100%", height = 32,
    align = "center", justify = "center", gap = 13 }
local msg = wrong and "Wrong password. Try again." or status
if msg ~= "" then table.insert(meta, text("auth-status", msg, 17, 500, "signal")) end
if not wrong then
    table.insert(meta, text("label", awake and (checking and "Authenticating…" or label) or "Type to unlock", 17, 500, ui.alpha("ink", .86)))
end
if caps and awake then
    table.insert(meta, ui.Row { id = "caps-lock", height = 32, padding_left = 13, padding_right = 13,
        radius = 16, fill = "primary", align = "center", gap = 8,
        text("caps-icon", "arrow_upward", 19, 400, "onPrimary", { family = t.symbol_family, width = 19 }),
        text("caps-text", "Caps Lock", 17, 500, "onPrimary") })
end
table.insert(root, ui.Box { id = "auth-controls", position = "absolute", left = 0, bottom = "13%", width = "100%",
    height = 75, ui.Row { id = "field-row", width = "100%", height = 75, justify = "center", field }, ui.Row(meta) })

return ui.Box(root)
