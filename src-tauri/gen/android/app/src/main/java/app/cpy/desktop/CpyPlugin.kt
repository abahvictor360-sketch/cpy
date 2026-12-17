package app.cpy.desktop

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.provider.Settings
import android.webkit.MimeTypeMap
import android.webkit.WebView
import android.widget.Toast
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File

@InvokeArg
class WriteClipArgs {
    var kind: String = "text"
    var text: String? = null
    var paths: Array<String> = arrayOf()
}

@InvokeArg
class HandlerArgs {
    lateinit var handler: Channel
}

@InvokeArg
class ToastArgs {
    var text: String = ""
}

/**
 * Native side of cpy on Android: clipboard, share sheet, pairing links, quick tile,
 * saving received files, and the background service. Rust calls the commands below;
 * events ("focus", "shared") go to the web UI, which calls back into Rust.
 */
@TauriPlugin
class CpyPlugin(private val activity: Activity) : Plugin(activity) {
    private val lock = Any()
    private var sharedText = ""
    private val sharedPaths = mutableListOf<String>()
    private var sharedLink = ""
    private var copying = 0
    private var tilePending = false
    /** Rust's event handler (focus, shared). */
    private var events: Channel? = null

    private fun emit(event: String, data: JSObject = JSObject()) {
        data.put("event", event)
        events?.send(data)
    }

    @Command
    fun setEventHandler(invoke: Invoke) {
        events = invoke.parseArgs(HandlerArgs::class.java).handler
        invoke.resolve(JSObject())
    }

    /** Files already saved to shared storage this session, so "copy again" reuses them. */
    private val published = HashMap<String, Uri>()

    override fun load(webView: WebView) {
        super.load(webView)
        activity.runOnUiThread {
            activity.window.decorView.viewTreeObserver.addOnWindowFocusChangeListener { focused ->
                if (focused) {
                    val tile = synchronized(lock) { val t = tilePending; tilePending = false; t }
                    // Android only lets the app read the clipboard once it has focus.
                    val ev = JSObject()
                    ev.put("tile", tile)
                    emit("focus", ev)
                }
            }
        }
        handleIntent(activity.intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIntent(intent)
    }

    // ---------- incoming intents ----------

    private fun handleIntent(intent: Intent?) {
        if (intent == null) return
        when (intent.action) {
            ACTION_SEND_CLIPBOARD -> synchronized(lock) { tilePending = true }
            Intent.ACTION_VIEW -> {
                val link = intent.dataString ?: return
                if (link.startsWith("cpy://")) {
                    synchronized(lock) { sharedLink = link }
                    emit("shared")
                }
            }
            Intent.ACTION_SEND -> {
                val stream = streamExtra(intent)
                val text = intent.getStringExtra(Intent.EXTRA_TEXT)
                if (stream != null) copyShared(listOf(stream))
                else if (!text.isNullOrBlank()) {
                    synchronized(lock) { sharedText = text }
                    emit("shared")
                }
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                val list = streamListExtra(intent)
                if (list.isNotEmpty()) copyShared(list)
            }
        }
        // Handle each intent once, even if the activity is recreated.
        intent.action = null
    }

    @Suppress("DEPRECATION")
    private fun streamExtra(intent: Intent): Uri? =
        if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        else intent.getParcelableExtra(Intent.EXTRA_STREAM)

    @Suppress("DEPRECATION")
    private fun streamListExtra(intent: Intent): List<Uri> =
        (if (Build.VERSION.SDK_INT >= 33) intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java)
        else intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM)) ?: emptyList()

    /** Copy shared files into the cache (the sender's grant does not last), then tell the UI. */
    private fun copyShared(uris: List<Uri>) {
        synchronized(lock) { copying++ }
        Thread {
            val dir = File(activity.cacheDir, "shared/${System.currentTimeMillis()}").apply { mkdirs() }
            val out = mutableListOf<String>()
            for (u in uris) {
                try {
                    val f = uniqueFile(dir, displayName(u))
                    activity.contentResolver.openInputStream(u)?.use { input -> f.outputStream().use { input.copyTo(it) } }
                    out.add(f.absolutePath)
                } catch (e: Exception) {
                    android.util.Log.w("cpy", "could not read shared item $u", e)
                }
            }
            synchronized(lock) {
                sharedPaths.addAll(out)
                copying--
            }
            emit("shared")
        }.start()
    }

    private fun displayName(u: Uri): String {
        var name: String? = null
        try {
            activity.contentResolver.query(u, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) name = c.getString(0)
            }
        } catch (_: Exception) {}
        if (name.isNullOrBlank()) {
            val ext = MimeTypeMap.getSingleton().getExtensionFromMimeType(activity.contentResolver.getType(u)) ?: "bin"
            name = "Shared item.$ext"
        }
        return name!!.replace('/', '_').replace('\\', '_')
    }

    private fun uniqueFile(dir: File, name: String): File {
        var f = File(dir, name)
        var n = 1
        val dot = name.lastIndexOf('.')
        val stem = if (dot > 0) name.substring(0, dot) else name
        val ext = if (dot > 0) name.substring(dot) else ""
        while (f.exists()) f = File(dir, "$stem (${n++})$ext")
        return f
    }

    @Command
    fun takeShared(invoke: Invoke) {
        val r = JSObject()
        synchronized(lock) {
            if (copying > 0) {
                // Still copying: the UI is told again when it is done.
                r.put("text", "")
                r.put("paths", JSArray())
                r.put("link", "")
            } else {
                r.put("text", sharedText)
                r.put("paths", JSArray(sharedPaths.toList()))
                r.put("link", sharedLink)
                sharedText = ""
                sharedPaths.clear()
                sharedLink = ""
            }
        }
        invoke.resolve(r)
    }

    // ---------- clipboard ----------

    @Command
    fun readClip(invoke: Invoke) {
        activity.runOnUiThread {
            val r = JSObject()
            if (!activity.hasWindowFocus()) {
                r.put("kind", "no_focus")
                invoke.resolve(r)
                return@runOnUiThread
            }
            val cm = activity.getSystemService(ClipboardManager::class.java)
            val clip = cm.primaryClip
            if (clip == null || clip.itemCount == 0) {
                r.put("kind", "none")
                invoke.resolve(r)
                return@runOnUiThread
            }
            val item = clip.getItemAt(0)
            val uri = item.uri
            if (uri != null && clip.description.hasMimeType("image/*")) {
                Thread {
                    try {
                        val dir = File(activity.cacheDir, "clip").apply { mkdirs() }
                        dir.listFiles()?.forEach { it.delete() }
                        val f = File(dir, "clip-${System.currentTimeMillis()}")
                        activity.contentResolver.openInputStream(uri)?.use { input -> f.outputStream().use { input.copyTo(it) } }
                        r.put("kind", "image")
                        r.put("path", f.absolutePath)
                    } catch (e: Exception) {
                        r.put("kind", "none")
                    }
                    invoke.resolve(r)
                }.start()
                return@runOnUiThread
            }
            val text = item.coerceToText(activity)?.toString() ?: ""
            r.put("kind", if (text.isBlank()) "none" else "text")
            r.put("text", text)
            invoke.resolve(r)
        }
    }

    @Command
    fun writeClip(invoke: Invoke) {
        val args = invoke.parseArgs(WriteClipArgs::class.java)
        Thread {
            try {
                val cm = activity.getSystemService(ClipboardManager::class.java)
                when (args.kind) {
                    "text" -> activity.runOnUiThread { cm.setPrimaryClip(ClipData.newPlainText("cpy", args.text ?: "")) }
                    else -> {
                        val uris = args.paths.map { publish(File(it)) }
                        if (uris.isNotEmpty()) {
                            val label = if (args.kind == "image") "Image" else "Files"
                            val clip = ClipData.newUri(activity.contentResolver, label, uris[0])
                            for (u in uris.drop(1)) clip.addItem(ClipData.Item(u))
                            activity.runOnUiThread { cm.setPrimaryClip(clip) }
                            notifySaved(args.kind, args.paths.size, uris[0])
                        }
                    }
                }
                invoke.resolve(JSObject())
            } catch (e: Exception) {
                invoke.reject(e.message ?: "could not write clipboard")
            }
        }.start()
    }

    /** Save a received file where the user can find it: photos and videos in the gallery, the rest in Download/cpy. */
    private fun publish(f: File): Uri {
        published[f.absolutePath]?.let { return it }
        val ext = f.extension.lowercase()
        val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
        val (collection, folder) = when {
            mime.startsWith("image/") -> MediaStore.Images.Media.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_PICTURES}/cpy"
            mime.startsWith("video/") -> MediaStore.Video.Media.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_MOVIES}/cpy"
            else -> MediaStore.Downloads.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_DOWNLOADS}/cpy"
        }
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, f.name)
            put(MediaStore.MediaColumns.MIME_TYPE, mime)
            put(MediaStore.MediaColumns.RELATIVE_PATH, folder)
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val resolver = activity.contentResolver
        val uri = resolver.insert(collection, values) ?: throw IllegalStateException("could not save ${f.name}")
        resolver.openOutputStream(uri)?.use { out -> f.inputStream().use { it.copyTo(out) } }
        values.clear()
        values.put(MediaStore.MediaColumns.IS_PENDING, 0)
        resolver.update(uri, values, null, null)
        published[f.absolutePath] = uri
        return uri
    }

    private fun notifySaved(kind: String, count: Int, first: Uri) {
        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) return
        CpyService.createChannels(activity)
        val title = when {
            kind == "image" -> "Image copied"
            count == 1 -> "File received"
            else -> "$count files received"
        }
        val where = if (kind == "image") "Saved to Pictures/cpy and ready to paste" else "Saved and ready to paste"
        val view = Intent(Intent.ACTION_VIEW).setData(first).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        val pi = android.app.PendingIntent.getActivity(
            activity, first.hashCode(), view,
            android.app.PendingIntent.FLAG_IMMUTABLE or android.app.PendingIntent.FLAG_UPDATE_CURRENT
        )
        val n = NotificationCompat.Builder(activity, CpyService.CHANNEL_RECEIVED)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle(title)
            .setContentText(where)
            .setContentIntent(pi)
            .setAutoCancel(true)
            .build()
        try {
            NotificationManagerCompat.from(activity).notify(first.hashCode(), n)
        } catch (_: SecurityException) {}
    }

    // ---------- misc ----------

    @Command
    fun deviceName(invoke: Invoke) {
        val name = Settings.Global.getString(activity.contentResolver, "device_name")
            ?.takeIf { it.isNotBlank() } ?: Build.MODEL
        val r = JSObject()
        r.put("name", name)
        invoke.resolve(r)
    }

    @Command
    fun startService(invoke: Invoke) {
        activity.runOnUiThread {
            if (Build.VERSION.SDK_INT >= 33 &&
                ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
            ) {
                ActivityCompat.requestPermissions(activity, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 41)
            }
            try {
                ContextCompat.startForegroundService(activity, Intent(activity, CpyService::class.java))
            } catch (e: Exception) {
                android.util.Log.w("cpy", "could not start service", e)
            }
            invoke.resolve(JSObject())
        }
    }

    @Command
    fun toast(invoke: Invoke) {
        val args = invoke.parseArgs(ToastArgs::class.java)
        activity.runOnUiThread {
            Toast.makeText(activity, args.text, Toast.LENGTH_SHORT).show()
            invoke.resolve(JSObject())
        }
    }

    @Command
    fun moveToBack(invoke: Invoke) {
        activity.runOnUiThread {
            activity.moveTaskToBack(true)
            invoke.resolve(JSObject())
        }
    }

    companion object {
        const val ACTION_SEND_CLIPBOARD = "app.cpy.SEND_CLIPBOARD"
    }
}
