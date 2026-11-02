# Making a mod work with Entangled Worlds

Most mods work without changes. This page is for mods that add entities,
patch the same files Entangled Worlds patches, or need something synced.

## Mod lists are compared on connect

Every player's proxy sends its enabled mods, in load order, to everyone else
when they connect. A missing mod or a different load order shows as a yellow
line at the bottom of the proxy window and in the Session tab. Material ids
follow mod load order, so a mismatch here is the usual cause of garbled
terrain: fix it before playing.

## Registering entities

Load a module through the extra-modules hook (see `ew_api_example/`):

```lua
-- init.lua of your mod
if ModIsEnabled("quant.ew") then
    ModLuaFileAppend("mods/quant.ew/files/api/extra_modules.lua", "mods/your_mod/ew_module.lua")
end
```

```lua
-- ew_module.lua
local ew_api = dofile_once("mods/quant.ew/files/api/ew_api.lua")

-- Sync these between players, the way built-in physics props are synced.
ew_api.register_synced_entity("data/entities/your_mod/boulder.xml")

-- Never sync these, even if they would be by default (e.g. an enemy each
-- player should simulate on their own).
ew_api.register_unsynced_entity("data/entities/your_mod/local_wisp.xml")

return {}
```

Both calls edit the entity's xml once at startup and cost nothing afterwards.
They do the same as adding the tags below by hand.

## Tags

Add these to an entity (in its xml, or with `EntityAddTag` before the next
`OnWorldPreUpdate` after it spawns).

| Tag | Effect |
|---|---|
| `ew_synced` | Sync an entity that would not be synced otherwise. |
| `ew_no_enemy_sync` | Do not sync an entity that would be synced otherwise. |
| `ew_synced_var` | On a `VariableStorageComponent` of a synced entity: sync that variable by name. |
| `ew_unique` | Kill the entity if another one from the same file spawned in the same chunk on any peer. |
| `ew_sync_child` | Sync this entity through des even when it is a child. |
| `ew_projectile_position_sync` | Sync a projectile's position through des. |

Tags Entangled Worlds sets itself and that a mod can read:

| Tag | Meaning |
|---|---|
| `player_unit` | Only the local player (and briefly a client's player while it fires a wand). |
| `ew_peer` | Every player, when not polymorphed. |
| `ew_client` | Every player except your own. |
| `ew_notplayer` | A player who died and is now a notplayer. |
| `ew_des` | Synced by des; culled on the next update if unloaded and reloaded. |

Variable storage components (by name): `ew_peer_id` (peer id in
`value_string`, on every player) and `ew_gid_lid` (on entities synced by des;
`value_bool` is true when you have authority over it).

## Compatibility folders

Code that only matters when a specific mod is enabled goes in
`quant.ew/files/compat/<mod id>/`, not in the systems themselves:

- `init.lua`, if present, is loaded at startup like a system (it may return
  `on_` hooks).
- Any other file is data a system asks for with
  `compat.data("<mod id>", "<file name without .lua>")`, which returns nil
  when that mod is not enabled.

Noita cannot list directories, so add the mod id to `KNOWN_MODS` in
`files/compat/compat.lua`. Example: `compat/Apotheosis/pvp_floors.lua` holds
Apotheosis's PvP floor layout.

## Patch failures are logged

Entangled Worlds patches some vanilla files at startup. When another mod has
changed one so the patch no longer applies, it is skipped and a line like this
is printed to `logger.txt`, once:

```
EW patch skipped (prepend, anchor not found): data/scripts/... <- <anchor>
```

If you see one of these with your mod enabled, that feature of Entangled
Worlds is not active; please report it with the line.
