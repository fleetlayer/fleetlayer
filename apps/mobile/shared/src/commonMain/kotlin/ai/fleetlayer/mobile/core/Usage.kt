package ai.fleetlayer.mobile.core

import kotlin.math.abs
import kotlin.math.sign
import kotlin.math.truncate
import kotlin.time.Instant
import kotlinx.serialization.json.JsonElement

/** How much of one allowance is used, and when it starts again. */
data class UsageWindow(
    /** 0 to 100. */
    val percent: Double,
    val resets: Instant? = null,
)

/** One Claude account's usage, from the newest readings any node sent about it. */
data class AccountUsage(
    /** The account's stable ID. */
    val id: String,
    val email: String? = null,
    /** Its place among the fleet's accounts, when the hub numbers them. */
    val number: Int? = null,
    val tier: String? = null,
    val fiveHour: UsageWindow? = null,
    val sevenDay: UsageWindow? = null,
    /** A week's allowance of one model, by the model's name, in name order. */
    val models: List<Model>,
    /** When the newest figure here was read. */
    val at: Instant,
) {
    data class Model(val name: String, val window: UsageWindow) {
        val id: String get() = name
    }
}

/** A reading as `GET /v1/readings` gives it; only the fields usage needs. */
class UsageReading internal constructor(val kind: String, val key: String, val at: String?, internal val data: Fields?) {
    internal class Window(val pct: Double?, val resetsAt: String?) {
        companion object {
            fun fromJson(json: JsonElement): Window {
                val o = json.asObject()
                return Window(pct = o.optional("pct") { it.asDouble() }, resetsAt = o.optional("resetsAt") { it.asString() })
            }
        }
    }

    internal class Fields(
        val fiveHour: Window?,
        val sevenDay: Window?,
        val models: Map<String, Window>?,
        val email: String?,
        val number: Int?,
        val tier: String?,
    ) {
        companion object {
            fun fromJson(json: JsonElement): Fields {
                val o = json.asObject()
                return Fields(
                    fiveHour = o.optional("fiveHour") { Window.fromJson(it) },
                    sevenDay = o.optional("sevenDay") { Window.fromJson(it) },
                    models = o.optional("models") { m -> m.asMap { Window.fromJson(it) } },
                    email = o.optional("email") { it.asString() },
                    number = o.optional("number") { it.asInt() },
                    tier = o.optional("tier") { it.asString() },
                )
            }
        }
    }

    companion object {
        fun fromJson(json: JsonElement): UsageReading {
            val o = json.asObject()
            return UsageReading(
                kind = o.required("kind") { it.asString() },
                key = o.required("key") { it.asString() },
                at = o.optional("at") { it.asString() },
                data = o.optional("data") { Fields.fromJson(it) },
            )
        }
    }
}

class ReadingsAnswer(val readings: List<UsageReading>) {
    companion object {
        fun fromJson(json: JsonElement): ReadingsAnswer =
            ReadingsAnswer(json.asObject().required("readings") { list -> list.asList { UsageReading.fromJson(it) } })
    }
}

/**
 * Each account's usage from a fleet's readings (`claude.usage`, named by `claude.signin_age`). Nodes report the same
 * account at different times and not every reading carries every figure, so each figure comes from the newest reading
 * that has it. An allowance whose reset time has passed is shown as started again.
 */
fun claudeUsage(readings: List<UsageReading>, now: Instant = DisplayClock.now): List<AccountUsage> {
    val accounts = LinkedHashMap<String, AccountUsage>()
    // When each figure in hand was read.
    val read = HashMap<String, Instant>()
    fun window(w: UsageReading.Window?): UsageWindow? {
        val pct = w?.pct ?: return null
        val resets = parseTime(w.resetsAt)
        if (resets != null && resets <= now) return UsageWindow(percent = 0.0)
        return UsageWindow(percent = minOf(100.0, maxOf(0.0, pct)), resets = resets)
    }
    for (reading in readings) {
        if (reading.kind != "claude.usage") continue
        val data = reading.data ?: continue
        val at = parseTime(reading.at) ?: Instant.DISTANT_PAST
        var account = accounts[reading.key] ?: AccountUsage(id = reading.key, models = emptyList(), at = at)
        account = account.copy(at = maxOf(account.at, at))
        fun newer(figure: String): Boolean {
            val key = reading.key + " " + figure
            if (at < (read[key] ?: Instant.DISTANT_PAST)) return false
            read[key] = at
            return true
        }
        window(data.fiveHour)?.let { five -> if (newer("5h")) account = account.copy(fiveHour = five) }
        window(data.sevenDay)?.let { seven -> if (newer("7d")) account = account.copy(sevenDay = seven) }
        for ((name, one) in data.models ?: emptyMap()) {
            val w = window(one) ?: continue
            if (!newer("model $name")) continue
            account = account.copy(models = account.models.filter { it.name != name } + AccountUsage.Model(name, w))
        }
        account = account.copy(models = account.models.sortedWith { a, b -> compareCodePoints(a.name, b.name) })
        accounts[reading.key] = account
    }
    for (reading in readings) {
        if (reading.kind != "claude.signin_age") continue
        val account = accounts[reading.key] ?: continue
        val data = reading.data ?: continue
        accounts[reading.key] = account.copy(
            email = data.email ?: account.email,
            number = data.number ?: account.number,
            tier = data.tier ?: account.tier,
        )
    }
    return accounts.values.sortedWith { a, b ->
        val n = (a.number ?: Int.MAX_VALUE).compareTo(b.number ?: Int.MAX_VALUE)
        if (n != 0) return@sortedWith n
        val e = compareCodePoints(a.email ?: "", b.email ?: "")
        if (e != 0) e else compareCodePoints(a.id, b.id)
    }
}

// Burn rate and forecasts (`GET /v1/usage/trend`). The control plane does the sums; this is its answer, and the few
// words the apps make of it.

/** `GET /v1/usage/trend`: each account's rates and each harness's pool of accounts. */
data class UsageTrend(
    val accounts: List<Account>,
    /** A pool per harness (`claude`, `codex`, `pi`). */
    val fleets: Map<String, Pool>,
) {
    data class Window(
        val pct: Double? = null,
        val resetsAt: String? = null,
        val ratePerHour: Double? = null,
        val avgPerHour: Double? = null,
        val runsOutAt: String? = null,
        val beforeReset: Boolean? = null,
    ) {
        /** When it runs out, if that's before it starts again. */
        val runsOut: Instant? get() = if (beforeReset == true) parseTime(runsOutAt) else null

        companion object {
            fun fromJson(json: JsonElement): Window {
                val o = json.asObject()
                return Window(
                    pct = o.optional("pct") { it.asDouble() },
                    resetsAt = o.optional("resetsAt") { it.asString() },
                    ratePerHour = o.optional("ratePerHour") { it.asDouble() },
                    avgPerHour = o.optional("avgPerHour") { it.asDouble() },
                    runsOutAt = o.optional("runsOutAt") { it.asString() },
                    beforeReset = o.optional("beforeReset") { it.asBoolean() },
                )
            }
        }
    }

    data class Windows(val sevenDay: Window? = null, val fiveHour: Window? = null, val models: Map<String, Window>? = null) {
        companion object {
            fun fromJson(json: JsonElement): Windows {
                val o = json.asObject()
                return Windows(
                    sevenDay = o.optional("sevenDay") { Window.fromJson(it) },
                    fiveHour = o.optional("fiveHour") { Window.fromJson(it) },
                    models = o.optional("models") { m -> m.asMap { Window.fromJson(it) } },
                )
            }
        }
    }

    data class Tokens(
        val perHour: Double? = null,
        val avgPerHour: Double? = null,
        val costPerHour: Double? = null,
        val avgCostPerHour: Double? = null,
    ) {
        companion object {
            fun fromJson(json: JsonElement): Tokens {
                val o = json.asObject()
                return Tokens(
                    perHour = o.optional("perHour") { it.asDouble() },
                    avgPerHour = o.optional("avgPerHour") { it.asDouble() },
                    costPerHour = o.optional("costPerHour") { it.asDouble() },
                    avgCostPerHour = o.optional("avgCostPerHour") { it.asDouble() },
                )
            }
        }
    }

    data class Account(
        val kind: String,
        val key: String,
        val email: String? = null,
        val number: Int? = null,
        val windows: Windows? = null,
        val tokens: Tokens? = null,
    ) {
        companion object {
            fun fromJson(json: JsonElement): Account {
                val o = json.asObject()
                return Account(
                    kind = o.required("kind") { it.asString() },
                    key = o.required("key") { it.asString() },
                    email = o.optional("email") { it.asString() },
                    number = o.optional("number") { it.asInt() },
                    windows = o.optional("windows") { Windows.fromJson(it) },
                    tokens = o.optional("tokens") { Tokens.fromJson(it) },
                )
            }
        }
    }

    /** When a pool runs dry and for how long. */
    data class Forecast(
        val dryAt: String? = null,
        val backAt: String? = null,
        val gapHours: Double? = null,
        val apiCost: Double? = null,
    ) {
        companion object {
            fun fromJson(json: JsonElement): Forecast {
                val o = json.asObject()
                return Forecast(
                    dryAt = o.optional("dryAt") { it.asString() },
                    backAt = o.optional("backAt") { it.asString() },
                    gapHours = o.optional("gapHours") { it.asDouble() },
                    apiCost = o.optional("apiCost") { it.asDouble() },
                )
            }
        }
    }

    data class Point(val at: String, val left: Double? = null) {
        companion object {
            fun fromJson(json: JsonElement): Point {
                val o = json.asObject()
                return Point(at = o.required("at") { it.asString() }, left = o.optional("left") { it.asDouble() })
            }
        }
    }

    /** What was left of a pool at a moment. */
    data class Level(val at: Instant, val left: Double)

    data class Pool(
        val accounts: Int? = null,
        /** 100 for each account. */
        val capacity: Double? = null,
        val left: Double? = null,
        val ratePerHour: Double? = null,
        val avgPerHour: Double? = null,
        val nextResetAt: String? = null,
        /** The pace the outlook goes by, chosen by the control plane, and what it's called. */
        val pacePerHour: Double? = null,
        val basis: String? = null,
        /** When every account runs out at that pace: null when it lasts. */
        val outlook: Forecast? = null,
        val costPerHour: Double? = null,
        val avgCostPerHour: Double? = null,
        val apiCostToNextReset: Double? = null,
        val series: List<Point>? = null,
        /** The soonest any account the hub read lately has room again (sc-12808): now or past when one has room. */
        val roomAt: String? = null,
        /** That account's email (else its key). */
        val roomAccount: String? = null,
    ) {
        /** How much of the pool is left, 0 to 100. */
        val percentLeft: Double?
            get() {
                val left = left ?: return null
                val capacity = capacity ?: return null
                if (capacity <= 0) return null
                return minOf(100.0, maxOf(0.0, left / capacity * 100))
            }

        /** When the pool runs dry, as the control plane forecasts it: null when it lasts. */
        val runsDry: Outlook?
            get() {
                val f = outlook ?: return null
                val dry = parseTime(f.dryAt) ?: return null
                return Outlook(dry = dry, back = parseTime(f.backAt), gapHours = f.gapHours, apiCost = f.apiCost)
            }

        /** What's left over time, oldest first, for a chart. */
        val history: List<Level>
            get() = (series ?: emptyList()).mapNotNull { p ->
                val at = parseTime(p.at) ?: return@mapNotNull null
                val left = p.left ?: return@mapNotNull null
                Level(at, left)
            }

        companion object {
            fun fromJson(json: JsonElement): Pool {
                val o = json.asObject()
                return Pool(
                    accounts = o.optional("accounts") { it.asInt() },
                    capacity = o.optional("capacity") { it.asDouble() },
                    left = o.optional("left") { it.asDouble() },
                    ratePerHour = o.optional("ratePerHour") { it.asDouble() },
                    avgPerHour = o.optional("avgPerHour") { it.asDouble() },
                    nextResetAt = o.optional("nextResetAt") { it.asString() },
                    pacePerHour = o.optional("pacePerHour") { it.asDouble() },
                    basis = o.optional("basis") { it.asString() },
                    outlook = o.optional("outlook") { Forecast.fromJson(it) },
                    costPerHour = o.optional("costPerHour") { it.asDouble() },
                    avgCostPerHour = o.optional("avgCostPerHour") { it.asDouble() },
                    apiCostToNextReset = o.optional("apiCostToNextReset") { it.asDouble() },
                    series = o.optional("series") { list -> list.asList { Point.fromJson(it) } },
                    roomAt = o.optional("roomAt") { it.asString() },
                    roomAccount = o.optional("roomAccount") { it.asString() },
                )
            }
        }
    }

    data class Outlook(
        val dry: Instant,
        val back: Instant? = null,
        val gapHours: Double? = null,
        val apiCost: Double? = null,
    )

    /** A pool and its harness's name. */
    data class NamedPool(val name: String, val pool: Pool)

    /** The pools worth showing, Claude's first: the ones with accounts that have limits. */
    val pools: List<NamedPool>
        get() = fleets.filter { (it.value.capacity ?: 0.0) > 0 }
            .entries
            .sortedWith { a, b -> compareCodePoints(if (a.key == "claude") "" else a.key, if (b.key == "claude") "" else b.key) }
            .map { NamedPool(it.key, it.value) }

    /** One account's window by the name the usage list shows it under (`5h`, `7d`, or a model's name). */
    fun window(of: String, name: String): Window? {
        val w = accounts.firstOrNull { it.key == of }?.windows ?: return null
        return when (name) {
            "5h" -> w.fiveHour
            "7d" -> w.sevenDay
            else -> w.models?.get(name)
        }
    }

    companion object {
        fun fromJson(json: JsonElement): UsageTrend {
            val o = json.asObject()
            return UsageTrend(
                accounts = o.required("accounts") { list -> list.asList { Account.fromJson(it) } },
                fleets = o.required("fleets") { m -> m.asMap { Pool.fromJson(it) } },
            )
        }
    }
}

/** Rounded to the nearest whole number, halves away from zero. */
private fun roundedAway(x: Double): Double {
    val whole = truncate(x)
    return if (abs(x - whole) >= 0.5) whole + sign(x) else whole
}

/** A span of hours in a few words: "40 minutes", "19 hours", "2 days". */
fun hoursInWords(hours: Double): String {
    fun some(n: Int, unit: String) = "$n $unit${if (n == 1) "" else "s"}"
    if (hours < 1) return some(maxOf(1, roundedAway(hours * 60).toInt()), "minute")
    if (hours < 48) return some(roundedAway(hours).toInt(), "hour")
    return some(roundedAway(hours / 24).toInt(), "day")
}

/** Dollars as a person reads them: cents under ten dollars, whole dollars above. */
fun dollars(amount: Double): String {
    if (amount < 10) {
        val cents = roundedAway(amount * 100).toLong()
        val sign = if (cents < 0) "-" else ""
        val a = abs(cents)
        return "$" + sign + (a / 100) + "." + (a % 100).toString().padStart(2, '0')
    }
    var digits = roundedAway(amount).toLong().toString()
    var out = ""
    while (digits.length > 3) {
        out = "," + digits.takeLast(3) + out
        digits = digits.dropLast(3)
    }
    return "$$digits$out"
}
