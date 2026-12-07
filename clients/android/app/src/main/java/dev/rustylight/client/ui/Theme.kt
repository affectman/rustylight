package dev.rustylight.client.ui

import androidx.compose.foundation.border
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rustylight.client.R

/** Same tokens as clients/launcher/ui/theme.slint: graphite ground, color from cover art, amber focus. */
internal object Rusty {
    val Bg = Color(0xFF0B0E13)
    val Surface = Color(0xFF151922)
    val Raised = Color(0xFF1F2430)
    val Field = Color(0xFF0F1319)
    val Line = Color(0xFF2A3140)
    val Text = Color(0xFFE8E6E3)
    val Strong = Color(0xFFF6F3EC)
    val Muted = Color(0xFFB5B9C2)
    val Dim = Color(0xFF8A909C)
    val Accent = Color(0xFFFFB547)
    val AccentSoft = Color(0xFFFFCB80)
    val OnAccent = Color(0xFF1A1206)
    val Live = Color(0xFFFF5D4F)
    val LiveText = Color(0xFFFF8A7E)
    val Ok = Color(0xFF4FD18B)
    val OkText = Color(0xFF8FE0B0)
    val Warn = Color(0xFFE0B27A)
    val DangerText = Color(0xFFFFBBAF)
}

internal val DisplayFont = FontFamily(
    Font(R.font.fira_sans_extra_condensed_semibold, FontWeight.SemiBold),
    Font(R.font.fira_sans_extra_condensed_bold, FontWeight.Bold),
)
internal val BodyFont = FontFamily(
    Font(R.font.fira_sans_regular, FontWeight.Normal),
    Font(R.font.fira_sans_medium, FontWeight.Medium),
    Font(R.font.fira_sans_semibold, FontWeight.SemiBold),
)

private val typography = Typography(
    displayLarge = TextStyle(fontFamily = DisplayFont, fontWeight = FontWeight.Bold, fontSize = 64.sp, lineHeight = 60.sp),
    displayMedium = TextStyle(fontFamily = DisplayFont, fontWeight = FontWeight.Bold, fontSize = 48.sp, lineHeight = 46.sp),
    headlineLarge = TextStyle(fontFamily = DisplayFont, fontWeight = FontWeight.Bold, fontSize = 36.sp, lineHeight = 36.sp),
    headlineSmall = TextStyle(fontFamily = DisplayFont, fontWeight = FontWeight.Bold, fontSize = 28.sp, lineHeight = 30.sp),
    titleLarge = TextStyle(fontFamily = DisplayFont, fontWeight = FontWeight.Bold, fontSize = 24.sp, lineHeight = 26.sp),
    titleMedium = TextStyle(fontFamily = BodyFont, fontWeight = FontWeight.SemiBold, fontSize = 16.sp, lineHeight = 22.sp),
    bodyLarge = TextStyle(fontFamily = BodyFont, fontSize = 16.sp, lineHeight = 23.sp),
    bodyMedium = TextStyle(fontFamily = BodyFont, fontSize = 14.sp, lineHeight = 20.sp),
    bodySmall = TextStyle(fontFamily = BodyFont, fontSize = 13.sp, lineHeight = 18.sp),
    labelLarge = TextStyle(fontFamily = BodyFont, fontWeight = FontWeight.SemiBold, fontSize = 15.sp),
    labelMedium = TextStyle(fontFamily = BodyFont, fontWeight = FontWeight.Medium, fontSize = 13.sp),
)

@Composable internal fun RustyTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = darkColorScheme(
            primary = Rusty.Accent, onPrimary = Rusty.OnAccent,
            secondary = Rusty.Ok, onSecondary = Rusty.Bg,
            background = Rusty.Bg, onBackground = Rusty.Text,
            surface = Rusty.Bg, onSurface = Rusty.Text,
            surfaceVariant = Rusty.Surface, onSurfaceVariant = Rusty.Muted,
            surfaceContainer = Rusty.Surface, surfaceContainerHigh = Rusty.Raised,
            surfaceContainerHighest = Rusty.Raised, surfaceContainerLow = Rusty.Surface,
            outline = Rusty.Line, outlineVariant = Rusty.Line,
            error = Rusty.Live, onError = Rusty.Bg,
            secondaryContainer = Rusty.Raised, onSecondaryContainer = Rusty.Strong,
        ),
        typography = typography,
        content = content,
    )
}

/** Visible focus for player controls driven by a D-pad, keyboard or controller. */
@Composable internal fun Modifier.focusRing(): Modifier {
    var focused by remember { mutableStateOf(false) }
    return onFocusChanged { focused = it.isFocused }
        .border(if (focused) 2.5.dp else 0.dp, if (focused) Rusty.Accent else Color.Transparent, RoundedCornerShape(10.dp))
}
