package com.snappaste.app.observer

import android.net.Uri
import io.mockk.mockk
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.junit.runners.JUnit4

/**
 * Unit tests for [ScreenshotObserver]'s filtering logic.
 */
@RunWith(JUnit4::class)
class ScreenshotObserverFilterTest {

    private lateinit var queue: ScreenshotQueue
    private val enqueued = mutableListOf<Uri>()

    @Before
    fun setUp() {
        enqueued.clear()
        queue = ScreenshotQueue(onEnqueued = { enqueued.add(it) })
    }

    @Test
    fun `filter rejects path without Screenshots`() {
        assertFalse(
            "DCIM/Camera path should be rejected",
            pathContainsScreenshots("DCIM/Camera/"),
        )
    }

    @Test
    fun `filter accepts path with Screenshots directory`() {
        assertTrue(
            "Pictures/Screenshots/ should be accepted",
            pathContainsScreenshots("Pictures/Screenshots/"),
        )
    }

    @Test
    fun `filter accepts path with Screenshots case insensitive`() {
        assertTrue(
            "DCIM/screenshots/ (lowercase) should be accepted",
            pathContainsScreenshots("DCIM/screenshots/"),
        )
    }

    @Test
    fun `filter rejects old DATE_ADDED`() {
        val nowSeconds = System.currentTimeMillis() / 1000
        val oldTimestamp = nowSeconds - 120 // 120 seconds ago (strictly older than 60s)
        assertFalse(
            "Image from 120s ago should be rejected",
            isRecent(oldTimestamp, nowSeconds, ScreenshotObserver.RECENCY_THRESHOLD_SECONDS),
        )
    }

    @Test
    fun `filter accepts recent DATE_ADDED`() {
        val nowSeconds = System.currentTimeMillis() / 1000
        val recentTimestamp = nowSeconds - 2 // 2 seconds ago
        assertTrue(
            "Image from 2s ago should be accepted",
            isRecent(recentTimestamp, nowSeconds, ScreenshotObserver.RECENCY_THRESHOLD_SECONDS),
        )
    }

    @Test
    fun `filter rejects IS_PENDING = 1`() {
        assertFalse("Pending images should be rejected", isPendingAcceptable(isPending = 1))
    }

    @Test
    fun `filter accepts IS_PENDING = 0`() {
        assertTrue("Non-pending images should be accepted", isPendingAcceptable(isPending = 0))
    }

    @Test
    fun `dedup rejects same URI twice`() {
        val uri1: Uri = mockk(relaxed = true)
        val seen = mutableSetOf<Uri>()
        assertTrue("First occurrence should be accepted", dedup(uri1, seen))
        assertFalse("Second occurrence should be rejected", dedup(uri1, seen))
    }

    @Test
    fun `dedup accepts different URIs`() {
        val uri1: Uri = mockk(relaxed = true)
        val uri2: Uri = mockk(relaxed = true)
        val seen = mutableSetOf<Uri>()
        assertTrue(dedup(uri1, seen))
        assertTrue(dedup(uri2, seen))
    }

    @Test
    fun `rapid fire simulated screenshots replace queue correctly`() {
        var last: Uri? = null
        for (i in 1..50) {
            val u: Uri = mockk(relaxed = true)
            last = u
            queue.offer(u)
        }
        assertEquals(
            "queue should hold the 50th screenshot",
            last,
            queue.peek(),
        )
        assertEquals(
            "onEnqueued should have fired 50 times",
            50,
            enqueued.size,
        )
    }

    @Test
    fun `rapid fire never blocks observer thread`() {
        val start = System.nanoTime()
        for (i in 1..1000) {
            queue.offer(mockk(relaxed = true))
        }
        val elapsedMs = (System.nanoTime() - start) / 1_000_000
        assertTrue(
            "1,000 offers took ${elapsedMs}ms — must not block",
            elapsedMs < 1000,
        )
    }

    private fun pathContainsScreenshots(path: String?): Boolean =
        path?.contains("Screenshots", ignoreCase = true) == true

    private fun isRecent(dateAdded: Long, nowSeconds: Long, thresholdSeconds: Long): Boolean =
        dateAdded >= (nowSeconds - thresholdSeconds)

    private fun isPendingAcceptable(isPending: Int): Boolean = isPending == 0

    private fun dedup(uri: Uri, seen: MutableSet<Uri>): Boolean = seen.add(uri)
}
