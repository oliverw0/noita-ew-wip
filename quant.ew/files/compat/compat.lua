-- Per-mod compatibility code lives in files/compat/<mod id>/ and is only
-- touched when that mod is enabled, so other mods never pay for it and
-- mod-specific branches stay out of the systems themselves.
--
-- files/compat/<mod id>/init.lua, if present, is loaded at startup like a
-- system (it may return `on_` hooks). Other files there are data that a
-- system asks for with compat.data(mod_id, name).

local compat = {}

-- Noita can't list directories, so every mod with a compat folder is named here.
local KNOWN_MODS = {
    "Apotheosis",
}

local function folder(mod_id)
    return "mods/quant.ew/files/compat/" .. mod_id .. "/"
end

function compat.load_all()
    for _, mod_id in ipairs(KNOWN_MODS) do
        local init = folder(mod_id) .. "init.lua"
        if ModIsEnabled(mod_id) and ModDoesFileExist(init) then
            print("EW: loading compatibility for " .. mod_id)
            ctx.dofile_and_add_hooks(init, "compat_" .. mod_id)
        end
    end
end

-- The table returned by files/compat/<mod_id>/<name>.lua, or nil when that
-- mod is not enabled or has no such file.
function compat.data(mod_id, name)
    if not ModIsEnabled(mod_id) then
        return nil
    end
    local path = folder(mod_id) .. name .. ".lua"
    if not ModDoesFileExist(path) then
        return nil
    end
    return dofile_once(path)
end

return compat
