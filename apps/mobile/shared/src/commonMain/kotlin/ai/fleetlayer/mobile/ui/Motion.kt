package ai.fleetlayer.mobile.ui

/**
 * Whether the person asked the system for less motion (Reduce Motion on the iPhone, animations off on Android). Only
 * the big transitions follow it, a picture growing to the whole screen for one: small animations (a pulse, a spinner)
 * keep running.
 */
internal expect fun reduceMotion(): Boolean
