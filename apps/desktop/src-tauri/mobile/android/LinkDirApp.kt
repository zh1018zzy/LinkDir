package app.linkdir.desktop

import android.app.Application

class LinkDirApp : Application() {
    override fun onCreate() {
        super.onCreate()
        instance = this
        System.loadLibrary("linkdir_desktop_lib")
        LinkDirNative.setStorage(filesDir.absolutePath)
        LinkDirNative.restore()
    }

    companion object {
        lateinit var instance: LinkDirApp
            private set
    }
}
