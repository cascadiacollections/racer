-- From the repository root:
-- aseprite -b design/loading/Racer.aseprite --script design/loading/export.lua
-- oxipng -o 4 art/splash*.png
local sprite = app.sprite
assert(sprite.width == 540 and sprite.height == 960 and #sprite.frames == 12)
local first = Image(540, 960)
first:drawSprite(sprite, 1)

-- The boot poster stays underneath. Store only changed pixels around
-- the car and gauge, leaving the rest of each tile transparent.
local atlas = Image(540 * 3, 360 * 4)
for i = 1, 11 do
    local frame = Image(540, 960)
    frame:drawSprite(sprite, i + 1)
    local dx, dy = i % 3 * 540, i // 3 * 360 - 552
    for pixel in frame:pixels() do
        local x, y = pixel.x, pixel.y
        if pixel() ~= first:getPixel(x, y) then
            assert(y >= 552 and y < 912, "Motion outside the atlas strip")
            atlas:drawPixel(x + dx, y + dy, pixel())
        end
    end
end
first:saveAs("art/splash.png")
atlas:saveAs("art/splash_motion.png")
