package app.drey.paperplane;

import android.app.Activity;
import android.app.Application;
import android.os.Bundle;

import org.gtk.android.RuntimeApplication;

/**
 * The application of GTK, which also tells Paper Plane whether it is on
 * screen: the chat in view counts as read only then.
 */
public class PaperPlaneApplication extends RuntimeApplication
		implements Application.ActivityLifecycleCallbacks {
	private int startedActivities = 0;

	@Override
	public void onCreate() {
		// Before the runtime of GTK calls the main function of the library.
		System.loadLibrary("paperplane");
		Bridge.setUp(this);
		registerActivityLifecycleCallbacks(this);
		super.onCreate();
	}

	private static boolean isWindow(Activity activity) {
		return !(activity instanceof OpenChatActivity);
	}

	@Override
	public void onActivityStarted(Activity activity) {
		if (isWindow(activity) && ++startedActivities == 1)
			Bridge.onForeground(true);
	}

	@Override
	public void onActivityStopped(Activity activity) {
		if (isWindow(activity) && --startedActivities == 0)
			Bridge.onForeground(false);
	}

	@Override
	public void onActivityResumed(Activity activity) {
		if (isWindow(activity))
			Bridge.setActivity(activity);
	}

	@Override
	public void onActivityPaused(Activity activity) {
		if (isWindow(activity))
			Bridge.setActivity(null);
	}

	@Override
	public void onActivityCreated(Activity activity, Bundle savedInstanceState) {}

	@Override
	public void onActivitySaveInstanceState(Activity activity, Bundle outState) {}

	@Override
	public void onActivityDestroyed(Activity activity) {}
}
