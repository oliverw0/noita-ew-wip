-- PvP floor layout for Apotheosis, which adds and moves biomes.
-- Loaded by pvp.lua through compat.data() only when Apotheosis is enabled.

local chunks_by_floor = {
    { { -3, 1, 3, 1 }, { 0, 0, 2, 0 } }, --(Collapsed) Mines
    { { -6, 3, 3, 4 }, { -7, 3, -7, 3 } }, --Coal Pits
    { { -5, 6, 4, 8 } }, --Snowy Depths
    { { 5, 11, 8, 12 } }, --Ant Nest
    { { 11, 11, 14, 17 } }, --Core Mines
    { { -4, 10, 2, 11 } }, --Hiisi Base
    { { 16, 1, 22, 5 }, { 17, 0, 21, 0 }, { 18, -1, 20, -1 } }, --Sand Cave/Pyramid
    { { -5, 13, 3, 15 } }, --Underground Jungle
    { { -9, 0, -7, 0 }, { -9, 1, -5, 1 } }, --Ancient Laboratory
    { { -6, 17, 4, 19 } }, --Vault
    { { -10, 15, -9, 18 }, { -8, 14, -7, 17 } }, --Lukki Lair
    { { -6, 29, 4, 32 } }, --The Work(below)
    { { -23, 1, -17, 5 } }, --Frozen Vault
    { { 18, 9, 20, 16 } }, --The Tower
    { { -30, -2, -26, -1 } }, --Island
    { { 24, 4, 30, 8 } }, --Overgrown Caverns
    { { -31, -13, -21, -10 } }, --Cloudscape
    { { -20, 25, -15, 28 } }, --Snowy Chasm
    { { -41, 15, -33, 18 } }, --Sunken Caverns
    { { 38, 2, 40, 4 } }, --Sinkhole
    { { 24, 16, 30, 20 } }, --Powerplant
    { { 34, 23, 38, 32 } }, --Virulent Caverns/Contaminated Outpost
    { { 34, 6, 35, 7 }, { 35, 4, 36, 5 } }, --Sinkhole(temple)
    { { -6, 21, 4, 23 }, { -6, 24, 2, 24 } }, --Temple of the Art
    { { 27, 27, 30, 31 } }, --Meat Realm (Tiny)
    { { 18, 25, 22, 30 } }, --Wizards Den
    { { 12, 18, 14, 20 } }, --Meat Realm (Heart)
    { { -6, -19, 4, -16 } }, --The Work(above)
    { { -6, 77, 4, 81 } }, --The Work(below below)
    { { 39, 8, 43, 17 }, { 44, 13, 47, 13 } }, --Temple of Sacrilegious Remains
}
local names_by_floor = {
    "(Collapsed) Mines",
    "Coal Pits",
    "Snowy Depths",
    "Ant Nest",
    "Core Mines",
    "Hiisi Base",
    "Sand Cave/Pyramid",
    "Underground Jungle",
    "Ancient Laboratory",
    "Vault",
    "Lukki Lair",
    "The Work (Below)",
    "Frozen Vault",
    "Tower",
    "Island",
    "Overgrown Caverns",
    "Cloudscape",
    "Snowy Chasm",
    "Sunken Caverns",
    "Sinkhole",
    "Powerplant",
    "Virulent Caverns/Contaminated Outpost",
    "Sinkhole (Temple)",
    "Temple of the Art",
    "Meat Realm (Tiny)",
    "Wizards Den",
    "Meat Realm (Heart)",
    "The Work (Above)",
    "The Work (Below Below)",
    "Temple of Sacrilegious Remains",
}

return {
    chunks_by_floor = chunks_by_floor,
    names_by_floor = names_by_floor,
}
