package io.github.hi9841.tdt.engine

import org.junit.Assert.assertEquals
import org.junit.Test

class SpeechModelTest {
    @Test
    fun pickerOffersTwoModelsAndNewInstallsStartWithTheSmallerOne() {
        assertEquals(listOf(SpeechModel.TdtV3, SpeechModel.Unified), SpeechModel.choices)
        assertEquals(SpeechModel.Unified, SpeechModel.resolve(null, false))
        assertEquals(SpeechModel.Unified, SpeechModel.resolve("unknown", true))
    }

    @Test
    fun oldInstallationsKeepTheirModel() {
        assertEquals(SpeechModel.Redux, SpeechModel.resolve(null, true))
        SpeechModel.entries.forEach { model ->
            assertEquals(model, SpeechModel.resolve(model.name, true))
        }
    }
}
