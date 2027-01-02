package editor.app

import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

object Palette {
    val background = Color(0xFF161617)
    val sheet = Color(0xFF1E1E20)
    val raised = Color(0xFF262628)
    val rule = Color.White.copy(alpha = 0.07f)
    val track = Color(0xFF3A3A3C)
    val handle = Color(0xFF6E6E73)
    val text = Color(0xFFF4F4F5)
    val muted = Color(0xFFA1A1A6)
    val accent = Color(0xFF4C8DFF)
}

object Type {
    @OptIn(ExperimentalTextApi::class)
    private val golos = FontFamily(
        listOf(FontWeight.Normal, FontWeight.Medium, FontWeight.SemiBold).map {
            Font(R.font.golos_text, it, variationSettings = FontVariation.Settings(FontVariation.weight(it.weight)))
        },
    )

    @OptIn(ExperimentalTextApi::class)
    private fun semiBold(font: Int) = FontFamily(
        Font(font, FontWeight.SemiBold, variationSettings = FontVariation.Settings(FontVariation.weight(FontWeight.SemiBold.weight))),
    )
    val typewriter = semiBold(R.font.jetbrains_mono)
    val handwriting = semiBold(R.font.caveat)

    val title = TextStyle(Palette.text, 24.sp, FontWeight.SemiBold, fontFamily = golos, lineHeight = 32.sp)
    val heading = TextStyle(Palette.text, 16.sp, FontWeight.SemiBold, fontFamily = golos, lineHeight = 24.sp)
    val body = TextStyle(Palette.text, 16.sp, fontFamily = golos, lineHeight = 22.sp)
    val button = TextStyle(Palette.text, 14.sp, FontWeight.SemiBold, fontFamily = golos, lineHeight = 20.sp)
    val name = TextStyle(Palette.text, 14.sp, FontWeight.Medium, fontFamily = golos, lineHeight = 20.sp)
    val note = TextStyle(Palette.muted, 14.sp, fontFamily = golos, lineHeight = 20.sp)
    val small = TextStyle(Palette.muted, 12.sp, fontFamily = golos, lineHeight = 16.sp, fontFeatureSettings = "tnum")
}

val CONTROL_SHAPE = RoundedCornerShape(8.dp)
val GUTTER = 16.dp

@Composable
fun EditorTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = darkColorScheme(
            primary = Palette.accent,
            background = Palette.background,
            surface = Palette.sheet,
            onSurface = Palette.text,
        ),
        content = content,
    )
}
