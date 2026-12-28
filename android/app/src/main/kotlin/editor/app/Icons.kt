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
    val chevron = outline("M8 6l4 4-4 4")
    val close = outline("M5.5 5.5l9 9M14.5 5.5l-9 9")
    val folder = outline(
        "M3 6a1.5 1.5 0 0 1 1.5-1.5h3.3l1.7 2h6A1.5 1.5 0 0 1 17 8v6a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 14z",
    )
    val more = solid(
        "M2.6 10a1.4 1.4 0 1 0 2.8 0a1.4 1.4 0 1 0-2.8 0zM8.6 10a1.4 1.4 0 1 0 2.8 0a1.4 1.4 0 1 0-2.8 0z" +
            "M14.6 10a1.4 1.4 0 1 0 2.8 0a1.4 1.4 0 1 0-2.8 0z",
    )
    val pause = outline("M7 5v10M13 5v10")
    val play = solid("M7 4.75 16 10l-9 5.25z")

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
