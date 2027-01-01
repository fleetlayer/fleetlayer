package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathBuilder
import androidx.compose.ui.graphics.vector.PathData
import androidx.compose.ui.graphics.vector.group
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/**
 * The symbols the iPhone app takes from SF Symbols, which only Apple's platforms have: drawn here in the same shapes,
 * in one colour each (a lighter part, like the computer's screen, is drawn at a lower opacity of it).
 */
object Symbols {
    val search = symbol("search") {
        stroke(2.1f) { circle(10.5f, 10.5f, 6.8f) }
        stroke(2.4f) {
            moveTo(15.6f, 15.6f)
            lineTo(20.6f, 20.6f)
        }
    }

    val clear = symbol("clear") {
        fill(evenOdd = true) {
            circle(12f, 12f, 10f)
            cross(12f, 12f, 5f, 0.95f, PI / 4)
        }
    }

    /** line.3.horizontal.decrease */
    val filter = symbol("filter") {
        stroke(1.35f) {
            moveTo(4.3f, 7.8f); lineTo(19.7f, 7.8f)
            moveTo(6f, 12f); lineTo(18f, 12f)
            moveTo(7.65f, 16.2f); lineTo(16.35f, 16.2f)
        }
    }

    /** chevron.right, as a list row's disclosure mark. */
    val chevron = symbol("chevron", 8f, 14f) {
        stroke(2.2f) {
            moveTo(1.4f, 1.4f)
            lineTo(6.6f, 7f)
            lineTo(1.4f, 12.6f)
        }
    }

    /** The back button's chevron over a conversation: pointing left, lighter than a row's. */
    val back = symbol("back", 8f, 14f) {
        stroke(1.5f) {
            moveTo(6.8f, 1f)
            lineTo(1.2f, 7f)
            lineTo(6.8f, 13f)
        }
    }

    val checkmark = symbol("checkmark") {
        stroke(2.4f) {
            moveTo(4.5f, 12.5f)
            lineTo(9.5f, 17.5f)
            lineTo(19.5f, 6.5f)
        }
    }

    val bellFill = symbol("bell.fill") { fill { bell() } }

    val bellSlashFill = symbol("bell.slash.fill") {
        group(clipPathData = slashGap()) { fill { bell() } }
        stroke(2f) { moveTo(3.8f, 3.8f); lineTo(20.2f, 20.2f) }
    }

    val bell = symbol("bell") { stroke(1.8f) { bell() } }

    val bellSlash = symbol("bell.slash") {
        group(clipPathData = slashGap()) { stroke(1.8f) { bell() } }
        stroke(1.8f) { moveTo(3.8f, 3.8f); lineTo(20.2f, 20.2f) }
    }

    val pauseCircleFill = symbol("pause.circle.fill") {
        fill(evenOdd = true) {
            circle(12f, 12f, 10f)
            roundRect(8.6f, 7.4f, 10.9f, 16.6f, 0.8f)
            roundRect(13.1f, 7.4f, 15.4f, 16.6f, 0.8f)
        }
    }

    val wifiSlash = symbol("wifi.slash") {
        group(clipPathData = slashGap()) {
            stroke(2.1f) {
                arc(12f, 19f, 5.2f)
                arc(12f, 19f, 10f)
            }
            fill { circle(12f, 19f, 1.6f) }
        }
        stroke(2f) { moveTo(3.8f, 3.8f); lineTo(20.2f, 20.2f) }
    }

    val personCropCircleBadgeXmark = symbol("person.crop.circle.badge.xmark") {
        group(clipPathData = PathData { rect(0f, 0f, 24f, 24f); circleReversed(18f, 18f, 6f) }) {
            stroke(1.7f) { circle(11f, 11f, 9f) }
            fill {
                circle(11f, 8.5f, 3.2f)
                moveTo(5.2f, 17.6f)
                curveTo(6.4f, 14.9f, 8.5f, 13.6f, 11f, 13.6f)
                curveTo(13.5f, 13.6f, 15.6f, 14.9f, 16.8f, 17.6f)
                curveTo(15.2f, 19.1f, 13.2f, 20f, 11f, 20f)
                curveTo(8.8f, 20f, 6.8f, 19.1f, 5.2f, 17.6f)
                close()
            }
        }
        stroke(1.8f) {
            moveTo(16f, 16f); lineTo(20f, 20f)
            moveTo(20f, 16f); lineTo(16f, 20f)
        }
    }

    val terminal = symbol("terminal") {
        stroke(1.6f) {
            roundRect(2.5f, 4f, 21.5f, 20f, 3f)
            moveTo(6.5f, 9f); lineTo(9.5f, 12f); lineTo(6.5f, 15f)
            moveTo(11.5f, 15.5f); lineTo(16.5f, 15.5f)
        }
    }

    val desktopcomputer = symbol("desktopcomputer") {
        stroke(1.6f) {
            roundRect(2.5f, 3.5f, 21.5f, 16.5f, 2.5f)
            moveTo(12f, 16.5f); lineTo(12f, 20.5f)
            moveTo(8f, 20.5f); lineTo(16f, 20.5f)
        }
    }

    val textMagnifyingGlass = symbol("text.magnifyingglass") {
        stroke(1.9f) {
            moveTo(3f, 6f); lineTo(16f, 6f)
            moveTo(3f, 11f); lineTo(8.5f, 11f)
            moveTo(3f, 16f); lineTo(7.5f, 16f)
            circle(15f, 14.5f, 4.2f)
            moveTo(18f, 17.5f); lineTo(21f, 20.5f)
        }
    }

    val personFill = symbol("person.fill") {
        fill {
            circle(12f, 7.5f, 4.3f)
            moveTo(3.8f, 20.5f)
            curveTo(3.8f, 16.2f, 7.4f, 13.6f, 12f, 13.6f)
            curveTo(16.6f, 13.6f, 20.2f, 16.2f, 20.2f, 20.5f)
            close()
        }
    }

    val arrowLeftArrowRight = symbol("arrow.left.arrow.right") {
        stroke(1.9f) {
            moveTo(3.5f, 8f); lineTo(19.5f, 8f)
            moveTo(15.5f, 4f); lineTo(19.5f, 8f); lineTo(15.5f, 12f)
            moveTo(20.5f, 16f); lineTo(4.5f, 16f)
            moveTo(8.5f, 12f); lineTo(4.5f, 16f); lineTo(8.5f, 20f)
        }
    }

    val sparkle = symbol("sparkle") {
        fill {
            moveTo(12f, 2f)
            curveTo(12.8f, 8f, 16f, 11.2f, 22f, 12f)
            curveTo(16f, 12.8f, 12.8f, 16f, 12f, 22f)
            curveTo(11.2f, 16f, 8f, 12.8f, 2f, 12f)
            curveTo(8f, 11.2f, 11.2f, 8f, 12f, 2f)
            close()
        }
    }

    val wrench = symbol("wrench.and.screwdriver") {
        stroke(2.6f) { moveTo(5f, 19f); lineTo(12.5f, 11.5f) }
        stroke(2f) {
            moveTo(13.9f, 4.4f)
            arcTo(5f, 5f, 0f, true, false, 19.6f, 10.1f)
            lineTo(16.6f, 9.4f)
            lineTo(14.6f, 7.4f)
            close()
        }
    }

    val circle = symbol("circle") { stroke(1.8f) { circle(12f, 12f, 9f) } }

    val circleFill = symbol("circle.fill") { fill { circle(12f, 12f, 9.8f) } }

    val appBadge = symbol("app.badge") {
        group(clipPathData = PathData { rect(0f, 0f, 24f, 24f); circleReversed(18.5f, 5.5f, 4.6f) }) {
            stroke(1.8f) { roundRect(3f, 3f, 21f, 21f, 4.5f) }
        }
        fill { circle(18.5f, 5.5f, 3.2f) }
    }

    val folder = symbol("folder") {
        stroke(1.8f) {
            moveTo(3f, 7f)
            lineTo(3f, 18f)
            arcTo(2f, 2f, 0f, false, false, 5f, 20f)
            lineTo(19f, 20f)
            arcTo(2f, 2f, 0f, false, false, 21f, 18f)
            lineTo(21f, 9f)
            arcTo(2f, 2f, 0f, false, false, 19f, 7f)
            lineTo(11f, 7f)
            lineTo(9f, 5f)
            lineTo(5f, 5f)
            arcTo(2f, 2f, 0f, false, false, 3f, 7f)
            close()
        }
    }

    // A session's conversation.

    /** ellipsis.circle, the conversation's menu. */
    val ellipsisCircle = symbol("ellipsis.circle") {
        stroke(1.7f) { circle(12f, 12f, 9.6f) }
        fill {
            circle(7.6f, 12f, 1.45f)
            circle(12f, 12f, 1.45f)
            circle(16.4f, 12f, 1.45f)
        }
    }

    val chevronDown = symbol("chevron.down", 14f, 8f) {
        stroke(2.2f) {
            moveTo(1.4f, 1.4f)
            lineTo(7f, 6.6f)
            lineTo(12.6f, 1.4f)
        }
    }

    val chevronUp = symbol("chevron.up", 14f, 8f) {
        stroke(2.2f) {
            moveTo(1.4f, 6.6f)
            lineTo(7f, 1.4f)
            lineTo(12.6f, 6.6f)
        }
    }

    val plus = symbol("plus") {
        stroke(2.4f) {
            moveTo(12f, 4.5f); lineTo(12f, 19.5f)
            moveTo(4.5f, 12f); lineTo(19.5f, 12f)
        }
    }

    /** Android's back arrow, in Material's top app bar. */
    val arrowBack = symbol("arrow.back") {
        stroke(2.2f) {
            moveTo(19.5f, 12f); lineTo(4.8f, 12f)
            moveTo(11f, 5.8f); lineTo(4.8f, 12f); lineTo(11f, 18.2f)
        }
    }

    /** Android's overflow menu: three dots, one above another. */
    val moreVertical = symbol("more.vertical") {
        fill {
            circle(12f, 5.5f, 1.9f)
            circle(12f, 12f, 1.9f)
            circle(12f, 18.5f, 1.9f)
        }
    }

    /** arrow.up, drawn on the send button's circle. */
    val arrowUp = symbol("arrow.up") {
        stroke(2.3f) {
            moveTo(12f, 19.5f); lineTo(12f, 5f)
            moveTo(5.8f, 11f); lineTo(12f, 4.8f); lineTo(18.2f, 11f)
        }
    }

    val stopFill = symbol("stop.fill") { fill { roundRect(5f, 5f, 19f, 19f, 2.2f) } }

    val xmarkCircleFill = symbol("xmark.circle.fill") {
        fill(evenOdd = true) {
            circle(12f, 12f, 10f)
            cross(12f, 12f, 5f, 0.95f, PI / 4)
        }
    }

    /** arrow.triangle.branch */
    val branch = symbol("arrow.triangle.branch") {
        stroke(1.8f) {
            moveTo(12f, 21f); lineTo(12f, 12.5f)
            moveTo(12f, 12.5f); lineTo(5.5f, 5f)
            moveTo(12f, 12.5f); lineTo(18.5f, 5f)
            moveTo(4.3f, 8.6f); lineTo(4.6f, 4f); lineTo(9.2f, 4.2f)
            moveTo(14.8f, 4.2f); lineTo(19.4f, 4f); lineTo(19.7f, 8.6f)
        }
    }

    val bubbleLeft = symbol("bubble.left") {
        stroke(1.7f) {
            moveTo(12f, 3.5f)
            curveTo(17.2f, 3.5f, 21f, 6.9f, 21f, 11f)
            curveTo(21f, 15.1f, 17.2f, 18.5f, 12f, 18.5f)
            curveTo(10.9f, 18.5f, 9.9f, 18.35f, 8.9f, 18.05f)
            lineTo(4.8f, 20.6f)
            lineTo(5.6f, 16.3f)
            curveTo(4f, 14.9f, 3f, 13.05f, 3f, 11f)
            curveTo(3f, 6.9f, 6.8f, 3.5f, 12f, 3.5f)
            close()
        }
    }

    val circleDotted = symbol("circle.dotted") {
        fill {
            for (i in 0 until 12) {
                val angle = 2 * PI * i / 12
                circle((12 + 8.6 * cos(angle)).toFloat(), (12 + 8.6 * sin(angle)).toFloat(), 1.05f)
            }
        }
    }

    val xmarkCircle = symbol("xmark.circle") {
        stroke(1.7f) {
            circle(12f, 12f, 9.2f)
            moveTo(8.8f, 8.8f); lineTo(15.2f, 15.2f)
            moveTo(15.2f, 8.8f); lineTo(8.8f, 15.2f)
        }
    }

    val checkmarkCircle = symbol("checkmark.circle") {
        stroke(1.7f) {
            circle(12f, 12f, 9.2f)
            moveTo(7.9f, 12.4f); lineTo(10.8f, 15.2f); lineTo(16.2f, 9f)
        }
    }

    val infoCircle = symbol("info.circle") {
        stroke(1.7f) {
            circle(12f, 12f, 9.2f)
        }
        stroke(2f) { moveTo(12f, 11f); lineTo(12f, 16.4f) }
        fill { circle(12f, 7.7f, 1.15f) }
    }

    val exclamationTriangle = symbol("exclamationmark.triangle") {
        stroke(1.7f) {
            moveTo(10.4f, 4.3f)
            curveTo(11.1f, 3.1f, 12.9f, 3.1f, 13.6f, 4.3f)
            lineTo(21.2f, 17.6f)
            curveTo(21.9f, 18.8f, 21f, 20.3f, 19.6f, 20.3f)
            lineTo(4.4f, 20.3f)
            curveTo(3f, 20.3f, 2.1f, 18.8f, 2.8f, 17.6f)
            close()
        }
        stroke(2f) { moveTo(12f, 9f); lineTo(12f, 13.6f) }
        fill { circle(12f, 16.9f, 1.15f) }
    }

    val arrowClockwise = symbol("arrow.clockwise") {
        stroke(1.9f) {
            moveTo(19.2f, 12f)
            arcTo(7.2f, 7.2f, 0f, true, true, 16.4f, 6.3f)
            moveTo(16.9f, 2.6f); lineTo(16.9f, 6.8f); lineTo(12.7f, 6.8f)
        }
    }

    val photoOnRectangle = symbol("photo.on.rectangle") {
        stroke(1.6f) {
            roundRect(6.5f, 3.5f, 21.5f, 15.5f, 2f)
            moveTo(3.5f, 7f); lineTo(3.5f, 18.5f)
            arcTo(1.5f, 1.5f, 0f, false, false, 5f, 20f)
            lineTo(18f, 20f)
            moveTo(8f, 14f); lineTo(12.5f, 9.5f); lineTo(15.5f, 12.5f); lineTo(17f, 11f); lineTo(20.5f, 14.5f)
        }
        fill { circle(16.8f, 7.4f, 1.4f) }
    }

    /** doc, a file going with a message. */
    val doc = symbol("doc") {
        stroke(1.7f) {
            moveTo(14f, 3f)
            lineTo(7f, 3f)
            arcTo(2f, 2f, 0f, false, false, 5f, 5f)
            lineTo(5f, 19f)
            arcTo(2f, 2f, 0f, false, false, 7f, 21f)
            lineTo(17f, 21f)
            arcTo(2f, 2f, 0f, false, false, 19f, 19f)
            lineTo(19f, 8f)
            close()
            moveTo(14f, 3f); lineTo(14f, 8f); lineTo(19f, 8f)
        }
    }

    val camera = symbol("camera") {
        stroke(1.7f) {
            moveTo(3f, 8.5f)
            arcTo(2f, 2f, 0f, false, true, 5f, 6.5f)
            lineTo(7.6f, 6.5f)
            lineTo(9.2f, 4f)
            lineTo(14.8f, 4f)
            lineTo(16.4f, 6.5f)
            lineTo(19f, 6.5f)
            arcTo(2f, 2f, 0f, false, true, 21f, 8.5f)
            lineTo(21f, 18f)
            arcTo(2f, 2f, 0f, false, true, 19f, 20f)
            lineTo(5f, 20f)
            arcTo(2f, 2f, 0f, false, true, 3f, 18f)
            close()
            circle(12f, 12.8f, 3.8f)
        }
    }

    val pencil = symbol("pencil") {
        stroke(1.7f) {
            moveTo(15.8f, 4.6f); lineTo(19.4f, 8.2f); lineTo(8.6f, 19f); lineTo(4.2f, 19.8f); lineTo(5f, 15.4f); close()
            moveTo(13.6f, 6.8f); lineTo(17.2f, 10.4f)
        }
    }

    /** square.and.arrow.up */
    val share = symbol("square.and.arrow.up") {
        stroke(1.7f) {
            moveTo(12f, 3f); lineTo(12f, 14.5f)
            moveTo(8.4f, 6.4f); lineTo(12f, 2.8f); lineTo(15.6f, 6.4f)
            moveTo(8.5f, 9.5f); lineTo(6.5f, 9.5f)
            arcTo(1.5f, 1.5f, 0f, false, false, 5f, 11f)
            lineTo(5f, 19.5f)
            arcTo(1.5f, 1.5f, 0f, false, false, 6.5f, 21f)
            lineTo(17.5f, 21f)
            arcTo(1.5f, 1.5f, 0f, false, false, 19f, 19.5f)
            lineTo(19f, 11f)
            arcTo(1.5f, 1.5f, 0f, false, false, 17.5f, 9.5f)
            lineTo(15.5f, 9.5f)
        }
    }

    /** chevron.up.chevron.down, after a picker's value in a form. */
    val chevronUpDown = symbol("chevron.up.chevron.down", 10f, 16f) {
        stroke(1.7f) {
            moveTo(1.6f, 5.6f); lineTo(5f, 2f); lineTo(8.4f, 5.6f)
            moveTo(1.6f, 10.4f); lineTo(5f, 14f); lineTo(8.4f, 10.4f)
        }
    }

    val minusCircleFill = symbol("minus.circle.fill") {
        fill(evenOdd = true) {
            circle(12f, 12f, 10f)
            roundRect(6.5f, 11f, 17.5f, 13f, 1f)
        }
    }

    /** line.3.horizontal: a row's handle for dragging it into place. */
    val reorder = symbol("line.3.horizontal", 24f, 16f) {
        stroke(1.8f) {
            moveTo(3f, 2.5f); lineTo(21f, 2.5f)
            moveTo(3f, 8f); lineTo(21f, 8f)
            moveTo(3f, 13.5f); lineTo(21f, 13.5f)
        }
    }

    val faceid = symbol("faceid") {
        stroke(1.7f) {
            moveTo(3f, 8f); lineTo(3f, 5.5f); arcTo(2.5f, 2.5f, 0f, false, true, 5.5f, 3f); lineTo(8f, 3f)
            moveTo(16f, 3f); lineTo(18.5f, 3f); arcTo(2.5f, 2.5f, 0f, false, true, 21f, 5.5f); lineTo(21f, 8f)
            moveTo(21f, 16f); lineTo(21f, 18.5f); arcTo(2.5f, 2.5f, 0f, false, true, 18.5f, 21f); lineTo(16f, 21f)
            moveTo(8f, 21f); lineTo(5.5f, 21f); arcTo(2.5f, 2.5f, 0f, false, true, 3f, 18.5f); lineTo(3f, 16f)
            moveTo(8.3f, 8.6f); lineTo(8.3f, 10.2f)
            moveTo(15.7f, 8.6f); lineTo(15.7f, 10.2f)
            moveTo(12f, 8.6f); lineTo(12f, 12.8f); lineTo(11f, 12.8f)
            moveTo(8.8f, 15.4f); curveTo(10.6f, 17.1f, 13.4f, 17.1f, 15.2f, 15.4f)
        }
    }

    /** A fingerprint: Android's sign that the phone checks it's you (sc-13337), where the iPhone shows [faceid]. */
    val fingerprint = symbol("fingerprint") {
        stroke(1.7f) {
            // The outer ridge, over the top.
            moveTo(5.1f, 8f); arcTo(8f, 8f, 0f, false, true, 18.9f, 8f)
            // The middle ridge, over and down both sides.
            moveTo(6.5f, 16f); lineTo(6.5f, 12f); arcTo(5.5f, 5.5f, 0f, false, true, 17.5f, 12f); lineTo(17.5f, 14f)
            moveTo(17.2f, 17.5f); lineTo(17.5f, 16.6f)
            // The inner ridge.
            moveTo(9f, 18.5f); lineTo(9f, 12f); arcTo(3f, 3f, 0f, false, true, 15f, 12f); lineTo(15f, 15f)
            moveTo(14.2f, 19.2f); lineTo(15f, 17.5f)
            // The core.
            moveTo(12f, 11.5f); lineTo(12f, 20.5f)
        }
    }

    /** How this phone checks it's you, for an Approve or Unlock button: [fingerprint] on Android, [faceid] elsewhere. */
    val presence get() = if (material) fingerprint else faceid

    val lockFill = symbol("lock.fill") {
        stroke(2f) {
            moveTo(8f, 10.5f); lineTo(8f, 7.5f); arcTo(4f, 4f, 0f, false, true, 16f, 7.5f); lineTo(16f, 10.5f)
        }
        fill { roundRect(5f, 10f, 19f, 21f, 2.2f) }
    }

    /** checkmark.seal, for "nothing waiting". */
    val checkmarkSeal = symbol("checkmark.seal") {
        stroke(1.6f) {
            val points = 24
            for (i in 0..points) {
                val angle = 2 * PI * i / points - PI / 2
                val r = if (i % 2 == 0) 10.2 else 8.6
                val x = (12 + r * cos(angle)).toFloat()
                val y = (12 + r * sin(angle)).toFloat()
                if (i == 0) moveTo(x, y) else lineTo(x, y)
            }
            close()
            moveTo(8.2f, 12.2f); lineTo(10.9f, 14.8f); lineTo(15.9f, 9.4f)
        }
    }

    /** person.badge.key, for a key waiting to be confirmed. */
    val personBadgeKey = symbol("person.badge.key") {
        stroke(1.6f) {
            circle(9.5f, 7.5f, 3.8f)
            moveTo(2.8f, 20f); curveTo(2.8f, 15.6f, 5.8f, 13.4f, 9.5f, 13.4f); curveTo(10.6f, 13.4f, 11.6f, 13.6f, 12.4f, 14f)
            circle(17.6f, 14.6f, 2.4f)
            moveTo(17.6f, 17f); lineTo(17.6f, 21.4f); lineTo(19.2f, 21.4f)
            moveTo(17.6f, 19.4f); lineTo(18.9f, 19.4f)
        }
    }

    /** building.2, before the fleet's name over a request. */
    val building = symbol("building.2") {
        stroke(1.5f) {
            roundRect(4f, 5f, 13f, 21f, 1f)
            moveTo(13f, 10f); lineTo(19f, 10f); arcTo(1f, 1f, 0f, false, true, 20f, 11f); lineTo(20f, 21f); lineTo(13f, 21f)
            moveTo(7f, 8.5f); lineTo(10f, 8.5f)
            moveTo(7f, 12f); lineTo(10f, 12f)
            moveTo(7f, 15.5f); lineTo(10f, 15.5f)
            moveTo(15.8f, 13.5f); lineTo(17.2f, 13.5f)
            moveTo(15.8f, 17f); lineTo(17.2f, 17f)
            moveTo(3f, 21f); lineTo(21f, 21f)
        }
    }

    val exclamationTriangleFill = symbol("exclamationmark.triangle.fill") {
        fill(evenOdd = true) {
            moveTo(10.3f, 3.6f)
            curveTo(11.1f, 2.2f, 12.9f, 2.2f, 13.7f, 3.6f)
            lineTo(22f, 18.2f)
            curveTo(22.8f, 19.6f, 21.8f, 21.2f, 20.2f, 21.2f)
            lineTo(3.8f, 21.2f)
            curveTo(2.2f, 21.2f, 1.2f, 19.6f, 2f, 18.2f)
            close()
            roundRect(11f, 8f, 13f, 14.6f, 1f)
            circle(12f, 17.4f, 1.25f)
        }
    }

    val globe = symbol("globe") {
        stroke(1.5f) {
            circle(12f, 12f, 9f)
            moveTo(3f, 12f); lineTo(21f, 12f)
            moveTo(12f, 3f); curveTo(9.2f, 5.6f, 8.2f, 8.6f, 8.2f, 12f); curveTo(8.2f, 15.4f, 9.2f, 18.4f, 12f, 21f)
            moveTo(12f, 3f); curveTo(14.8f, 5.6f, 15.8f, 8.6f, 15.8f, 12f); curveTo(15.8f, 15.4f, 14.8f, 18.4f, 12f, 21f)
            moveTo(4.6f, 7.4f); lineTo(19.4f, 7.4f)
            moveTo(4.6f, 16.6f); lineTo(19.4f, 16.6f)
        }
    }

    /** circle.lefthalf.filled, for the theme: a ring with its left half filled. */
    val circleLeftHalf = symbol("circle.lefthalf.filled") {
        stroke(1.7f) { circle(12f, 12f, 8.6f) }
        fill {
            moveTo(12f, 3.4f)
            arcTo(8.6f, 8.6f, 0f, false, false, 12f, 20.6f)
            close()
        }
    }

    /** square.grid.2x2.fill, for the status marks: four of the logo's squares. */
    val squareGrid = symbol("square.grid.2x2.fill") {
        fill {
            roundRect(3.5f, 3.5f, 10.8f, 10.8f, 2f)
            roundRect(13.2f, 3.5f, 20.5f, 10.8f, 2f)
            roundRect(3.5f, 13.2f, 10.8f, 20.5f, 2f)
            roundRect(13.2f, 13.2f, 20.5f, 20.5f, 2f)
        }
    }

    val xmark = symbol("xmark") {
        stroke(2.1f) {
            moveTo(6f, 6f); lineTo(18f, 18f)
            moveTo(18f, 6f); lineTo(6f, 18f)
        }
    }

    // The tab bar's, filled as the system fills a tab's symbol.

    /** bubble.left.and.text.bubble.right.fill */
    val sessions = symbol("sessions", 28f, 24f) {
        // The bubble behind stops a little short of the one in front, all the way round it.
        group(clipPathData = PathData { rect(0f, 0f, 28f, 24f); roundRectReversed(9.27f, 5.05f, 28.6f, 20.2f, 3.7f) }) {
            fill { roundRect(0.3f, 1.6f, 20.85f, 17.05f, 2.55f) }
            fill {
                moveTo(5f, 16.5f)
                lineTo(5f, 20f)
                lineTo(5.6f, 20.9f)
                lineTo(6.3f, 20.6f)
                lineTo(9.8f, 16.5f)
                close()
            }
        }
        fill(evenOdd = true) {
            roundRect(10.37f, 6.15f, 27.5f, 19.1f, 2.65f)
            roundRect(14.65f, 10.25f, 23.6f, 11.65f, 0.7f)
            roundRect(14.65f, 13.55f, 21.1f, 14.95f, 0.7f)
        }
        fill {
            moveTo(18f, 18.8f)
            lineTo(22.3f, 22.5f)
            lineTo(22.9f, 22.8f)
            lineTo(23.5f, 22.5f)
            lineTo(23.8f, 21.8f)
            lineTo(23.8f, 18.8f)
            close()
        }
    }

    /** desktopcomputer, with its screen lighter than its frame. */
    val machines = symbol("machines", 28f, 24f) {
        fill(evenOdd = true) {
            roundRect(2f, 2f, 26f, 17f, 2.4f)
            roundRect(3.9f, 3.9f, 24.1f, 15.1f, 0.8f)
        }
        fill(alpha = 0.32f) { rect(3.9f, 3.9f, 24.1f, 15.1f) }
        fill {
            rect(11.6f, 17f, 16.4f, 20.2f)
            roundRect(8.4f, 19.6f, 19.6f, 21.8f, 1.1f)
        }
    }

    /** gauge.with.needle.fill */
    val usage = symbol("usage") {
        fill(evenOdd = true) {
            circle(12f, 12f, 10.6f)
            moveTo(6.9f, 6.9f)
            lineTo(13.5f, 11.2f)
            arcTo(1.7f, 1.7f, 0f, false, true, 11.2f, 13.5f)
            close()
        }
    }

    /** checkmark.seal.fill */
    val approvals = symbol("approvals") {
        fill(evenOdd = true) {
            val points = 24
            for (i in 0 until points) {
                val angle = 2 * PI * i / points - PI / 2
                val r = if (i % 2 == 0) 11.2 else 9.4
                val x = (12 + r * cos(angle)).toFloat()
                val y = (12 + r * sin(angle)).toFloat()
                if (i == 0) moveTo(x, y) else lineTo(x, y)
            }
            close()
            moveTo(7.4f, 12.3f)
            lineTo(8.7f, 11f)
            lineTo(10.8f, 13.1f)
            lineTo(15.3f, 8.6f)
            lineTo(16.6f, 9.9f)
            lineTo(10.8f, 15.7f)
            close()
        }
    }

    /** checklist: three ticks, each beside its line (the Needs you tab). */
    val todo = symbol("todo") {
        for (row in 0 until 3) {
            val y = 5.2f + row * 6.8f
            stroke(2.1f) {
                moveTo(1.6f, y)
                lineTo(3.6f, y + 2f)
                lineTo(7.4f, y - 2.2f)
            }
            fill { roundRect(10.4f, y - 1.15f, 22.6f, y + 1.15f, 1.15f) }
        }
    }

    /** gearshape.fill */
    val settings = symbol("settings") {
        fill(evenOdd = true) {
            val teeth = 8
            val outer = 11.2
            val inner = 8.6
            val steps = teeth * 4
            for (i in 0 until steps) {
                // Each tooth: up, across the top, down, across the root.
                val angle = 2 * PI * i / steps - PI / steps * 1.5
                val r = if (i % 4 == 1 || i % 4 == 2) outer else inner
                val x = (12 + r * cos(angle)).toFloat()
                val y = (12 + r * sin(angle)).toFloat()
                if (i == 0) moveTo(x, y) else lineTo(x, y)
            }
            close()
            circle(12f, 12f, 3.6f)
        }
    }
}

/** A symbol in one colour, as tall as `size` (a wide symbol is wider). */
@Composable
fun Symbol(symbol: ImageVector, tint: Color, size: Dp = 17.dp, modifier: Modifier = Modifier) {
    val ratio = symbol.viewportWidth / symbol.viewportHeight
    Image(
        painter = rememberVectorPainter(symbol),
        contentDescription = null,
        colorFilter = ColorFilter.tint(tint),
        modifier = modifier.size(size * ratio, size),
    )
}

private fun symbol(name: String, width: Float = 24f, height: Float = 24f, block: ImageVector.Builder.() -> Unit): ImageVector =
    ImageVector.Builder(name, width.dp, height.dp, width, height).apply(block).build()

private fun ImageVector.Builder.stroke(width: Float, block: PathBuilder.() -> Unit) = path(
    stroke = SolidColor(Color.Black),
    strokeLineWidth = width,
    strokeLineCap = StrokeCap.Round,
    strokeLineJoin = StrokeJoin.Round,
    pathBuilder = block,
)

private fun ImageVector.Builder.fill(evenOdd: Boolean = false, alpha: Float = 1f, block: PathBuilder.() -> Unit) = path(
    fill = SolidColor(Color.Black),
    fillAlpha = alpha,
    pathFillType = if (evenOdd) PathFillType.EvenOdd else PathFillType.NonZero,
    pathBuilder = block,
)

private fun PathBuilder.circle(cx: Float, cy: Float, r: Float) {
    moveTo(cx - r, cy)
    arcTo(r, r, 0f, true, true, cx + r, cy)
    arcTo(r, r, 0f, true, true, cx - r, cy)
    close()
}

/** A circle drawn the other way round: inside a clip drawn clockwise, a hole. */
private fun PathBuilder.circleReversed(cx: Float, cy: Float, r: Float) {
    moveTo(cx - r, cy)
    arcTo(r, r, 0f, true, false, cx + r, cy)
    arcTo(r, r, 0f, true, false, cx - r, cy)
    close()
}

/** The upper part of a circle's ring, from 45° left of straight up to 45° right of it. */
private fun PathBuilder.arc(cx: Float, cy: Float, r: Float) {
    val d = (r * cos(PI / 4)).toFloat()
    moveTo(cx - d, cy - d)
    arcTo(r, r, 0f, false, true, cx + d, cy - d)
}

private fun PathBuilder.rect(left: Float, top: Float, right: Float, bottom: Float) {
    moveTo(left, top)
    lineTo(right, top)
    lineTo(right, bottom)
    lineTo(left, bottom)
    close()
}

private fun PathBuilder.roundRect(left: Float, top: Float, right: Float, bottom: Float, r: Float) {
    moveTo(left + r, top)
    lineTo(right - r, top)
    arcTo(r, r, 0f, false, true, right, top + r)
    lineTo(right, bottom - r)
    arcTo(r, r, 0f, false, true, right - r, bottom)
    lineTo(left + r, bottom)
    arcTo(r, r, 0f, false, true, left, bottom - r)
    lineTo(left, top + r)
    arcTo(r, r, 0f, false, true, left + r, top)
    close()
}

private fun PathBuilder.roundRectReversed(left: Float, top: Float, right: Float, bottom: Float, r: Float) {
    moveTo(left + r, top)
    arcTo(r, r, 0f, false, false, left, top + r)
    lineTo(left, bottom - r)
    arcTo(r, r, 0f, false, false, left + r, bottom)
    lineTo(right - r, bottom)
    arcTo(r, r, 0f, false, false, right, bottom - r)
    lineTo(right, top + r)
    arcTo(r, r, 0f, false, false, right - r, top)
    close()
}

/** A plus of arms `reach` long and `half` thick on each side, turned by `angle`, as one outline. */
private fun PathBuilder.cross(cx: Float, cy: Float, reach: Float, half: Float, angle: Double) {
    val outline = listOf(
        half to reach, half to half, reach to half, reach to -half, half to -half, half to -reach,
        -half to -reach, -half to -half, -reach to -half, -reach to half, -half to half, -half to reach,
    )
    for ((i, p) in outline.withIndex()) {
        val x = (cx + p.first * cos(angle) - p.second * sin(angle)).toFloat()
        val y = (cy + p.first * sin(angle) + p.second * cos(angle)).toFloat()
        if (i == 0) moveTo(x, y) else lineTo(x, y)
    }
    close()
}

/** Everything but a band along the diagonal a slash is drawn on, so the slash stands apart from what it crosses. */
private fun slashGap(gap: Float = 2.4f): List<androidx.compose.ui.graphics.vector.PathNode> = PathData {
    moveTo(gap, 0f); lineTo(24f, 0f); lineTo(24f, 24f - gap); close()
    moveTo(0f, gap); lineTo(24f - gap, 24f); lineTo(0f, 24f); close()
}

private fun PathBuilder.bell() {
    moveTo(12f, 3f)
    curveTo(8.4f, 3f, 6.1f, 5.7f, 6.1f, 9.2f)
    lineTo(6.1f, 13.1f)
    lineTo(4.4f, 15.6f)
    curveTo(3.9f, 16.4f, 4.4f, 17.2f, 5.3f, 17.2f)
    lineTo(18.7f, 17.2f)
    curveTo(19.6f, 17.2f, 20.1f, 16.4f, 19.6f, 15.6f)
    lineTo(17.9f, 13.1f)
    lineTo(17.9f, 9.2f)
    curveTo(17.9f, 5.7f, 15.6f, 3f, 12f, 3f)
    close()
    moveTo(9.4f, 18.4f)
    curveTo(9.6f, 19.8f, 10.7f, 20.8f, 12f, 20.8f)
    curveTo(13.3f, 20.8f, 14.4f, 19.8f, 14.6f, 18.4f)
    close()
}
