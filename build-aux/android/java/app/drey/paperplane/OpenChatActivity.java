package app.drey.paperplane;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.ComponentName;
import android.content.Intent;
import android.os.Bundle;

import org.gtk.android.ToplevelActivity;

/**
 * A tap on a notification: opens its chat and brings the window to the front.
 * Android lets only an activity do that, so this one shows nothing.
 */
public class OpenChatActivity extends Activity {
	@Override
	protected void onCreate(Bundle savedInstanceState) {
		super.onCreate(savedInstanceState);

		Intent intent = getIntent();
		Bridge.onOpenChat(
				intent.getStringExtra(Bridge.EXTRA_ACCOUNT),
				intent.getLongExtra(Bridge.EXTRA_CHAT, 0));
		showWindow();
		finish();
	}

	private void showWindow() {
		// A second activity of GTK would stay empty: there is one window.
		for (ActivityManager.AppTask task : getSystemService(ActivityManager.class).getAppTasks()) {
			ComponentName base = task.getTaskInfo().baseActivity;
			if (base != null && ToplevelActivity.class.getName().equals(base.getClassName())) {
				task.moveToFront();
				return;
			}
		}
		startActivity(getPackageManager().getLaunchIntentForPackage(getPackageName()));
	}
}
