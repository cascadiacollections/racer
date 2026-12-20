extends Node2D

# The boot image is 3x the game's logical resolution. Aseprite's twelve
# frames share the sky and footer, so only the car strip needs an atlas.
const FRAME_SECONDS := 0.065
const WIPE_SECONDS := 0.65
const INK := Color8(16, 18, 28)

var racer: Racer
var poster: Texture2D = load("res://art/splash.png")
var motion: Texture2D
var elapsed := 0.0
var reveal := 0.0


func _init(game: Racer) -> void:
	racer = game
	if not racer.calm_mode():
		motion = load("res://art/splash_motion.png")


func _process(delta: float) -> void:
	if not racer.opening_demo_active():
		queue_free()
		return
	if not racer.opening_demo_loading():
		reveal += delta / WIPE_SECONDS
		if motion == null or reveal >= 1.0:
			queue_free()
			return
	elapsed += delta
	queue_redraw()


# Reveal the running demo behind a slanted stripe, stepped in whole game
# pixels. The extra travel clears both ends even on the tallest phone.
func _edge(y: int) -> int:
	return 3 * floori((smoothstep(0.0, 1.0, reveal) * 870 - 165 - y * 0.25) / 3)


func _draw() -> void:
	var height := get_viewport_rect().size.y
	var flip := -1.0 if racer.direct_screen_flip() else 1.0
	draw_set_transform(Vector2(0, height / 2), 0, Vector2(1, flip) / 3)
	if motion == null or reveal == 0:
		draw_rect(Rect2(0, -height * 1.5, 540, height * 3), INK)
		draw_texture(poster, Vector2(0, -480))
		if motion == null:
			return

	var frame := int(elapsed / FRAME_SECONDS) % 12
	var source := Vector2(frame % 3, floori(frame / 3.0)) * Vector2(540, 360)
	if reveal == 0:
		draw_texture_rect_region(motion, Rect2(0, 72, 540, 360), Rect2(source, Vector2(540, 360)))
	else:
		_wipe(source)
	_rain()


func _wipe(source: Vector2) -> void:
	for y in range(-600, 600, 12):
		var edge := _edge(y)
		var x := maxi(0, edge)
		if x < 540:
			var dest := Rect2(x, y, 540 - x, 12)
			if y < -480 or y >= 480:
				draw_rect(dest, INK)
			else:
				draw_texture_rect_region(poster, dest, Rect2(x, y + 480, dest.size.x, 12))
				if y >= 72 and y < 432:
					var region := Rect2(source + Vector2(x, y - 72), dest.size)
					draw_texture_rect_region(motion, dest, region)
		if edge > 0 and edge < 555:
			draw_rect(Rect2(edge - 15, y, 6, 12), Color8(255, 212, 68))
			draw_rect(Rect2(edge - 6, y, 6, 12), Color8(233, 51, 67))


func _rain() -> void:
	# Wind drives rain across the sky at two speeds. Leave the wordmark clear.
	for i in 84:
		var speed := 260 + 110 * (i % 2)
		var x := posmod(i * 137 - int(elapsed * speed), 564)
		var y := posmod(i * 317 + int(elapsed * speed * 0.64), 540) - 480
		if (y < -380 or y > -210) and x > _edge(y) + 24:
			var streak := Vector2(12, -8) * (1 + i % 2)
			draw_line(Vector2(x, y), Vector2(x, y) - streak, Color(0.78, 0.9, 1, 0.45))
