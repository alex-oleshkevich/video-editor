package editor.app

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

private const val GRID = 20f
private const val STROKE = 1.5f

object Icons {
    val back = outline("M12 5l-5 5 5 5")
    val captions = outline(
        "M5.25 4.25h9.5a2.5 2.5 0 0 1 2.5 2.5v6.5a2.5 2.5 0 0 1-2.5 2.5h-9.5a2.5 2.5 0 0 1-2.5-2.5v-6.5" +
            "a2.5 2.5 0 0 1 2.5-2.5zM6 10h2.5M11 10h3M6 12.75h5M13.5 12.75h.5",
    )
    val check = outline("M4.5 10.5l3.5 3.5 7.5-8")
    val chevron = outline("M8 6l4 4-4 4")
    val close = outline("M5.5 5.5l9 9M14.5 5.5l-9 9")
    val film = outline(
        "M5 4h10a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zM8.5 7.75v4.5L12.25 10z",
    )
    val folder = outline(
        "M3 6a1.5 1.5 0 0 1 1.5-1.5h3.3l1.7 2h6A1.5 1.5 0 0 1 17 8v6a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 14z",
    )
    val grip = solid(
        listOf(7.5f, 12.5f).flatMap { x -> listOf(5, 10, 15).map { y -> x to y } }
            .joinToString("") { (x, y) -> "M${x - 1.3f} ${y}a1.3 1.3 0 1 0 2.6 0a1.3 1.3 0 1 0-2.6 0z" },
    )
    val media = outline(
        "M5.25 3.75h9.5a2.5 2.5 0 0 1 2.5 2.5v7.5a2.5 2.5 0 0 1-2.5 2.5h-9.5a2.5 2.5 0 0 1-2.5-2.5v-7.5" +
            "a2.5 2.5 0 0 1 2.5-2.5zM5.75 8a1.25 1.25 0 1 0 2.5 0a1.25 1.25 0 1 0-2.5 0z" +
            "M4 15.5l4.5-4 3 2.5 2.5-2.25 3.25 3",
    )
    val more = solid(
        "M2.6 10a1.4 1.4 0 1 0 2.8 0a1.4 1.4 0 1 0-2.8 0zM8.6 10a1.4 1.4 0 1 0 2.8 0a1.4 1.4 0 1 0-2.8 0z" +
            "M14.6 10a1.4 1.4 0 1 0 2.8 0a1.4 1.4 0 1 0-2.8 0z",
    )
    val pause = outline("M7 5v10M13 5v10")
    val plus = outline("M10 4v12M4 10h12")
    val play = solid("M7 4.75 16 10l-9 5.25z")
    val redo = outline("M13 4l3.5 3.5L13 11M16.5 7.5H8a4.25 4.25 0 0 0 0 8.5h4")
    val share = outline("M10 12.5V3.5M6.75 6.5 10 3.25l3.25 3.25M4 10.5V15a1.5 1.5 0 0 0 1.5 1.5h9A1.5 1.5 0 0 0 16 15v-4.5")
    val speed = outline("M4.2 15.5a7.5 7.5 0 1 1 11.6 0M10 11l3-3.5")
    val split = outline(
        "M10 3v14M7 6H4.5A1.5 1.5 0 0 0 3 7.5v5A1.5 1.5 0 0 0 4.5 14H7" +
            "M13 6h2.5A1.5 1.5 0 0 1 17 7.5v5a1.5 1.5 0 0 1-1.5 1.5H13",
    )
    val swap = outline("M4 7h11M12 4l3 3-3 3M16 13H5M8 10l-3 3 3 3")
    val trash = outline(
        "M3.5 5.5h13M7.5 5.5V4a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v1.5M5 5.5l.7 10a1.5 1.5 0 0 0 1.5 1.4h5.6" +
            "a1.5 1.5 0 0 0 1.5-1.4l.7-10M8.5 9v4.5M11.5 9v4.5",
    )
    val undo = outline("M7 4 3.5 7.5 7 11M3.5 7.5H12a4.25 4.25 0 0 1 0 8.5H8")
    val volume = outline(
        "M3 7.75h2.75L10 4.25v11.5l-4.25-3.5H3zM13 7.5a3.5 3.5 0 0 1 0 5M15.25 5.25a6.75 6.75 0 0 1 0 9.5",
    )

    val warning = outline("M10 3.75 17 16H3zM10 8.5v3.5M10 14v0.1")

    private fun outline(path: String) = icon {
        addPath(
            addPathNodes(path),
            stroke = SolidColor(Color.White),
            strokeLineWidth = STROKE,
            strokeLineCap = StrokeCap.Round,
            strokeLineJoin = StrokeJoin.Round,
        )
    }

    private fun solid(path: String) = icon { addPath(addPathNodes(path), fill = SolidColor(Color.White)) }

    private fun icon(draw: ImageVector.Builder.() -> Unit) =
        ImageVector.Builder(defaultWidth = 24.dp, defaultHeight = 24.dp, viewportWidth = GRID, viewportHeight = GRID)
            .apply(draw)
            .build()
}
