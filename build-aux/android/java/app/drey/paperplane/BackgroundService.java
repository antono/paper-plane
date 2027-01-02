package app.drey.paperplane;

import android.app.Notification;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;

/**
 * Keeps Paper Plane running, and so connected to Telegram, while it is not on
 * screen: Android freezes or ends applications in the background otherwise.
 * Push messages would need the services of Google and a server.
 */
public class BackgroundService extends Service {
	private static final int NOTIFICATION = 2;
	private static final String PREFERENCES = "background";
	private static final String ENABLED = "enabled";

	private static SharedPreferences preferences(Context context) {
		return context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE);
	}

	/** Remembers the choice for the next start of the device. */
	static void setEnabled(Context context, boolean enabled) {
		preferences(context).edit().putBoolean(ENABLED, enabled).apply();
		if (enabled)
			start(context);
		else
			context.stopService(new Intent(context, BackgroundService.class));
	}

	static void startIfEnabled(Context context) {
		if (preferences(context).getBoolean(ENABLED, false))
			start(context);
	}

	private static void start(Context context) {
		try {
			context.startForegroundService(new Intent(context, BackgroundService.class));
		} catch (IllegalStateException e) {
			// Not allowed from the background; the next time on screen does it.
			Log.w(Bridge.TAG, "Could not start the background service", e);
		}
	}

	@Override
	public int onStartCommand(Intent intent, int flags, int startId) {
		Intent launch = getPackageManager().getLaunchIntentForPackage(getPackageName());
		Notification notification = new Notification.Builder(this, Bridge.CHANNEL_BACKGROUND)
				.setSmallIcon(R.drawable.ic_notification)
				.setColor(0xFF3584E4)
				.setContentTitle("Waiting for messages")
				.setCategory(Notification.CATEGORY_SERVICE)
				.setShowWhen(false)
				.setOngoing(true)
				.setContentIntent(PendingIntent.getActivity(
						this, 0, launch, PendingIntent.FLAG_IMMUTABLE))
				.build();

		if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
			startForeground(NOTIFICATION, notification,
					ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
		else
			startForeground(NOTIFICATION, notification);

		Bridge.onServiceStarted();
		return START_STICKY;
	}

	@Override
	public IBinder onBind(Intent intent) {
		return null;
	}
}
