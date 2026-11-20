-- SPDX-License-Identifier: GPL-3.0-only
-- Durable view state is presentation-only. Authentication input is Rust-owned.
return {
    stores = {
        hour = "12", minute = "00", period = "AM", date = "",
        bullets = 0, prompt = "Enter your password  →", status = "",
        caps = false, layout = "English (US)", layout_count = 1, focus = 0, active = true,
        scale = 1, can_restart = false, can_power = false,
        light = false, awake = false, wrong = false, checking = false, grow = 0, seed = 1, shake = 0,
        family = "IBM Plex Sans", display = "IBM Plex Sans", display_weight = 400,
        greeter = false, username = "", visible_text = "", session_name = "Wayland session",
        session_list = "", picker = false,
    },
    actions = {
        submit = function(_) end,
        layout_next = function(_) end,
        restart = function(_) end,
        poweroff = function(_) end,
        pick_session = function(_) end,
    },
    computed = {},
}
