-- Parts of EW api that are guaranteed to be stable and can be used only from ew lua context.

local ew_api = {}

-- Creates an rpc namespace. See ew_api_example for how to use it.
ew_api.new_rpc_namespace = net.new_rpc_namespace_with_id

-- In rpc, returns player_data of a peer who called that rpc.
function ew_api.rpc_player_data()
    return ctx.rpc_player_data
end

-- Sync entities spawned from this xml file between players, like the
-- built-in physics props (adds the `ew_synced` tag). Call it from a module you
-- append to extra_modules.lua (see ew_api_example), before entities spawn.
function ew_api.register_synced_entity(filename)
    constants.phys_sync_allowed[filename] = true
    util.add_tag_to(filename, "ew_synced")
end

-- Never sync entities spawned from this xml file, even when they would be
-- otherwise, e.g. an enemy each player should simulate on their own (adds the
-- `ew_no_enemy_sync` tag).
function ew_api.register_unsynced_entity(filename)
    util.add_tag_to(filename, "ew_no_enemy_sync")
end

return ew_api
