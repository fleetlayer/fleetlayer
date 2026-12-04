package ai.fleetlayer.mobile.ui

import android.animation.ValueAnimator

/** Android has no Reduce Motion: the nearest is animations turned off (the animator duration scale at 0). */
internal actual fun reduceMotion(): Boolean = !ValueAnimator.areAnimatorsEnabled()
