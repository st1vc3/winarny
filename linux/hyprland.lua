-- The desktop's settings. winarny-session passes the size and rate in WINARNY_MODE.
-- For your own, put them in ~/.config/winarny/hyprland.lua, which is read last.
local mode = os.getenv("WINARNY_MODE") or ""
-- Hyprland only takes scales, in steps of 1/120, that leave a whole number of
-- points each way. This is the one closest to 1.5; screens for remote control
-- can have odd sizes.
local function best_scale()
    local w, h = mode:match("(%d+)x(%d+)")
    if not w then return 1 end
    for away = 0, 80 do
        for _, scale in ipairs({ 180 + away, 180 - away }) do
            if w * 120 % scale == 0 and h * 120 % scale == 0 then return scale / 120 end
        end
    end
    return 1
end
hl.monitor({ output = "winarny", mode = mode, position = "0x0", scale = best_scale() })
-- Or the screen that Hyprland has at first, which nobody sees, takes the 1.
hl.workspace_rule({ workspace = "1", monitor = "winarny", default = true })
hl.env("XCURSOR_SIZE", "24")
-- Programs get their own helper for the GPU, in place of Hyprland's.
hl.env("LD_PRELOAD", os.getenv("WINARNY_PRELOAD") or "")

hl.config({
    general = {
        gaps_in = 5,
        gaps_out = 12,
        border_size = 2,
        col = {
            active_border = { colors = { "rgba(33ccffee)", "rgba(00ff99ee)" }, angle = 45 },
            inactive_border = "rgba(595959aa)",
        },
    },
    decoration = { rounding = 10 },
    dwindle = { preserve_split = true },
    -- Keys repeat when Windows says so, and not by themselves.
    input = { repeat_rate = 0 },
    -- winarny-session watches over Hyprland, in place of start-hyprland.
    misc = { disable_watchdog_warning = true },
    -- It says "updated" on a new installation too.
    ecosystem = { no_update_news = true },
    -- There is no monitor to draw the pointer separately, so it is part of the picture.
    cursor = { no_hardware_cursors = 1 },
})

hl.on("hyprland.start", function()
    -- Your own settings for the bar go first.
    hl.exec_cmd("ls ~/.config/waybar/config* > /dev/null 2>&1 && exec waybar || exec waybar -c /usr/lib/winarny/waybar.jsonc")
end)

local super = "SUPER"
hl.bind(super .. " + Return", hl.dsp.exec_cmd("foot"))
hl.bind(super .. " + Q", hl.dsp.exec_cmd("foot"))
hl.bind(super .. " + Space", hl.dsp.exec_cmd("fuzzel"))
hl.bind(super .. " + R", hl.dsp.exec_cmd("fuzzel"))
hl.bind(super .. " + E", hl.dsp.exec_cmd("thunar"))
hl.bind(super .. " + C", hl.dsp.window.close())
hl.bind(super .. " + V", hl.dsp.window.float({ action = "toggle" }))
hl.bind(super .. " + J", hl.dsp.layout("togglesplit"))
for _, direction in ipairs({ "left", "right", "up", "down" }) do
    hl.bind(super .. " + " .. direction, hl.dsp.focus({ direction = direction }))
end
for i = 1, 10 do
    -- By its place, as not every layout has digits there without Shift.
    local key = "code:" .. (i + 9)
    hl.bind(super .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(super .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
end
hl.bind(super .. " + mouse:272", hl.dsp.window.drag(), { mouse = true })
hl.bind(super .. " + mouse:273", hl.dsp.window.resize(), { mouse = true })

local own = (os.getenv("HOME") or "") .. "/.config/winarny/hyprland.lua"
local file = io.open(own)
if file then
    file:close()
    dofile(own)
end