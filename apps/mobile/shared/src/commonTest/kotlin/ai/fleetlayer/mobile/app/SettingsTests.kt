package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.FleetView
import ai.fleetlayer.mobile.core.IconChoice
import ai.fleetlayer.mobile.core.IconRule
import ai.fleetlayer.mobile.core.SessionIcon
import ai.fleetlayer.mobile.core.Theme
import ai.fleetlayer.mobile.core.ViewGroup
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import ai.fleetlayer.mobile.ui.askedAt
import ai.fleetlayer.mobile.ui.shortAgo
import ai.fleetlayer.mobile.ui.doneAgo
import ai.fleetlayer.mobile.ui.englishRelativeLong
import ai.fleetlayer.mobile.ui.firstCharacters
import ai.fleetlayer.mobile.ui.oneDecimal
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

@OptIn(ExperimentalCoroutinesApi::class)
class SettingsTests {
    private val options = DemoOptions(frozen = true, numbered = false)
    private val first = Account(id = "", address = DemoOptions.ADDRESS, handle = "sam")
    private val second = Account(id = "work", address = DemoOptions.SECOND, handle = "sam")

    @AfterTest
    fun unfreeze() {
        DisplayClock.fixed = null
    }

    private fun TestScope.model(
        accounts: List<Account> = listOf(first),
        kept: MutableList<ViewSettings> = mutableListOf(),
        keptAccounts: MutableList<List<Account>> = mutableListOf(),
        tokens: TokenStore = MemoryTokens.demo(accounts),
        pictures: IconPictures = MemoryIconPictures(),
    ): AppModel {
        DisplayClock.fixed = options.launched
        val server = DemoServer(options, backgroundScope)
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        val model = AppModel(
            scope,
            { DemoTransport(server, it.address) },
            accounts,
            keepSettings = { kept += it },
            jitter = { 0.0 },
            tokens = tokens,
            keepAccounts = { keptAccounts += it },
            iconPictures = pictures,
        )
        runCurrent()
        return model
    }

    @Test
    fun aChangedSettingIsKept() = runTest {
        val kept = mutableListOf<ViewSettings>()
        val model = model(kept = kept)
        model.settings = model.settings.copy(theme = Theme.DARK)
        model.settings = model.settings.copy(expandTools = true)
        assertEquals(Theme.DARK, kept.last().theme)
        assertTrue(kept.last().expandTools)
        // The same value again isn't a change.
        model.settings = model.settings.copy()
        assertEquals(2, kept.size)
    }

    @Test
    fun aPictureIconStaysOnThePhoneAndTheRestGoesWithTheFleet() = runTest {
        val model = model()
        val name = assertNotNull(model.addPicture(byteArrayOf(1, 2, 3)))
        assertEquals(listOf(name), model.settings.pictures)
        model.setIcon(IconChoice(image = name), listOf("docs@server", "planning@server"))
        assertEquals(name, model.settings.imageIcons["docs@server"])
        assertNull(model.view.icons["docs@server"])

        model.setIcon(IconChoice(icon = SessionIcon(icon = "rocket")), listOf("docs@server"))
        assertNull(model.settings.imageIcons["docs@server"])
        assertEquals("rocket", model.view.icons["docs@server"]?.icon)

        model.settings = model.settings.copy(iconRules = listOf(IconRule("r1", IconRule.Match.CONTAINS, "plan", IconChoice(image = name))))
        // Removing the picture takes every icon and rule that used it.
        model.removePicture(name)
        assertEquals(emptyList(), model.settings.pictures)
        assertNull(model.settings.imageIcons["planning@server"])
        assertEquals(emptyList(), model.settings.iconRules)

        model.followRules(listOf("docs@server"))
        assertNull(model.view.icons["docs@server"])
    }

    @Test
    fun groupsAreAddedRenamedMovedAndRemoved() {
        var view = FleetView()
        view = view.addingGroup("  Release  ", id = "g1").addingGroup("Docs", id = "g2").addingGroup("   ", id = "g3")
        assertEquals(listOf("Release", "Docs"), view.groups.map { it.label })
        view = view.renamingGroup("g1", "Shipping").renamingGroup("g2", "")
        assertEquals(listOf("Shipping", "Docs"), view.groups.map { it.label })
        assertEquals("x".repeat(GROUP_NAME_MOST), view.addingGroup("x".repeat(80), id = "g4").groups.last().label)
        view = view.withGroupIcon("g2", SessionIcon(icon = "book-open"))
        assertEquals("book-open", view.groups[1].icon?.icon)
        view = view.movingGroup(1, 0)
        assertEquals(listOf("g2", "g1"), view.groups.map { it.id })
        view = view.moved("docs@server", "g1")
        assertEquals("g1", view.group("docs@server")?.id)
        view = view.removingGroup(1)
        assertEquals(listOf("g2"), view.groups.map { it.id })
        assertNull(view.group("docs@server"))
        assertEquals(listOf(1, 2, 3), listOf(1, 2, 3).moved(0, 5))
        assertEquals(listOf(2, 3, 1), listOf(1, 2, 3).moved(0, 2))
    }

    @Test
    fun aDraggedSessionLandsInItsGroup() = runTest {
        val model = model()
        model.changeView { it.copy(groups = listOf(ViewGroup(id = "g1", label = "Release"))) }
        model.changeView { it.moved("docs@server", "g1") }
        assertEquals("g1", model.view.group("docs@server")?.id)
        model.changeView { it.moved("docs@server", null) }
        assertNull(model.view.group("docs@server"))
    }

    @Test
    fun disconnectingOneFleetShowsTheOther() = runTest {
        val keptAccounts = mutableListOf<List<Account>>()
        val tokens = MemoryTokens.demo(listOf(first, second))
        val model = model(listOf(first, second), keptAccounts = keptAccounts, tokens = tokens)
        assertEquals(first, model.current)
        model.disconnect()
        assertEquals(second, model.current)
        assertEquals(listOf(second), keptAccounts.last())
        assertNull(tokens.token(first.tokenName))
        model.disconnect()
        assertNull(model.current)
        assertEquals(emptyList(), model.accounts)
    }

    @Test
    fun theFirstCharactersOfAnIconAreWholeOnes() {
        assertEquals("AB", firstCharacters("ABC", 2))
        assertEquals("🚀", firstCharacters("🚀x", 1))
    }

    @Test
    fun timesAreInWords() {
        val now = Instant.parse("2026-12-03T12:00:00Z")
        assertEquals("now", englishRelativeLong(now - 10.seconds, now, named = true))
        assertEquals("5 minutes ago", englishRelativeLong(now - 5.minutes, now, named = true))
        assertEquals("yesterday", englishRelativeLong(now - 1.days, now, named = true))
        assertEquals("1 day ago", englishRelativeLong(now - 1.days, now, named = false))
        assertEquals("in 3 hours", englishRelativeLong(now + 3.hours, now, named = true))
        assertTrue(askedAt((now - 20.seconds).toEpochMilliseconds(), now).startsWith("Just now · "))
        assertEquals("just now", doneAgo(now - 20.seconds, now))
        assertEquals("2h ago", doneAgo(now - 2.hours - 5.minutes, now))
        assertEquals("1w ago", doneAgo(now - 9.days, now))
        // How long ago a Needs you item was asked, in the dashboard's words (#354).
        assertEquals("just now", shortAgo((now - 20.seconds).toEpochMilliseconds(), now))
        assertEquals("5m ago", shortAgo((now - 5.minutes).toEpochMilliseconds(), now))
        assertEquals("2h ago", shortAgo((now - 125.minutes).toEpochMilliseconds(), now))
        assertEquals("yesterday", shortAgo((now - 30.hours).toEpochMilliseconds(), now))
        assertTrue(shortAgo(Instant.parse("2026-11-20T12:00:00Z").toEpochMilliseconds(), now).endsWith("Nov"), "a day this year")
        assertTrue(shortAgo(Instant.parse("2025-11-20T12:00:00Z").toEpochMilliseconds(), now).endsWith("2025"), "with the year when it isn't this one")
        // A clock a little ahead of the phone's is never "in 3 sec.".
        assertEquals("just now", shortAgo((now + 5.seconds).toEpochMilliseconds(), now))
        assertEquals("3.1", oneDecimal(3.06))
        assertEquals("0.0", oneDecimal(0.0))
    }

    @Test
    fun usageIsRead() = runTest {
        // Usage reads the demo's readings and forecasts.
        val model = model()
        val usage = assertNotNull(model.usage())
        assertTrue(usage.isNotEmpty())
        val trend = assertNotNull(model.usageTrend())
        assertFalse(trend.pools.isEmpty())
        advanceTimeBy(1.seconds)
    }
}
