package dev.rustylight.client

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle

/** The public entry point for previously installed home screen and TV shortcuts. */
class StreamActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val token = if (intent.action == Intent.ACTION_VIEW) launcherToken(intent.dataString) else null
        if (token != null) {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(launcherUri(token)), this, PlayerActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
        finish()
    }
}
