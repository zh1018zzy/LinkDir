package app.lount.desktop

import android.app.Application

class LountApp : Application() {
    override fun onCreate() {
        super.onCreate()
        instance = this
        System.loadLibrary("lount_desktop_lib")
        LountNative.setStorage(filesDir.absolutePath)
        LountNative.restore()
    }

    companion object {
        lateinit var instance: LountApp
            private set
    }
}
