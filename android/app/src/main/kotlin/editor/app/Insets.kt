package editor.app

import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection

/** The padding of the library reads the insets while it measures, and keeps the old ones after a turn of the phone. */
@Composable
fun Modifier.insetsPadding(insets: WindowInsets): Modifier {
    val direction = LocalLayoutDirection.current
    return with(LocalDensity.current) {
        padding(
            insets.getLeft(this, direction).toDp(),
            insets.getTop(this).toDp(),
            insets.getRight(this, direction).toDp(),
            insets.getBottom(this).toDp(),
        )
    }
}
