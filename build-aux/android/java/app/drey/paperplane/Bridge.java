package app.drey.paperplane;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.BitmapShader;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Shader;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import androidx.annotation.Keep;

/**
 * Connects Paper Plane (src/android_notifications.rs) with the notifications
 * of Android. The strings are not translated, as the rest of the Android
 * build.
 */
@Keep
final class Bridge {
	static final String TAG = "paperplane";

	static final String CHANNEL_BACKGROUND = "background";
	private static final String CHANNEL_MESSAGES = "messages";
	private static final String CHANNEL_SILENT = "silent-messages";

	/** The id of the notifications of chats, which their tags tell apart. */
	private static final int CHAT_NOTIFICATION = 1;

	static final String EXTRA_ACCOUNT = "account";
	static final String EXTRA_CHAT = "chat";
	static final String EXTRA_MESSAGE = "message";

	private static Context context;
	// Only used on the main thread of Android.
	private static Activity activity;
	private static boolean permissionWanted = false;

	private Bridge() {}

	private static native void init();
	static native void onForeground(boolean foreground);
	static native void onServiceStarted();
	static native void onOpenChat(String account, long chat);
	static native void onMarkRead(String account, long chat, long message);

	static void setUp(Context application) {
		context = application;

		NotificationManager manager = manager();
		NotificationChannel messages = new NotificationChannel(
				CHANNEL_MESSAGES, "Messages", NotificationManager.IMPORTANCE_HIGH);
		messages.enableVibration(true);
		manager.createNotificationChannel(messages);
		manager.createNotificationChannel(new NotificationChannel(
				CHANNEL_SILENT, "Silent messages", NotificationManager.IMPORTANCE_LOW));
		NotificationChannel background = new NotificationChannel(
				CHANNEL_BACKGROUND, "Running in the background", NotificationManager.IMPORTANCE_LOW);
		background.setDescription("Shown while Paper Plane waits for messages");
		background.setShowBadge(false);
		manager.createNotificationChannel(background);

		init();
	}

	private static NotificationManager manager() {
		return context.getSystemService(NotificationManager.class);
	}

	static void setActivity(Activity current) {
		activity = current;
		askPermission();
	}

	/** Asks for the permission to notify, once the application is on screen. */
	static void requestPermission() {
		new Handler(Looper.getMainLooper()).post(() -> {
			permissionWanted = true;
			askPermission();
		});
	}

	private static void askPermission() {
		if (!permissionWanted || activity == null)
			return;
		// Once per process; Android stops asking after the second refusal.
		permissionWanted = false;
		if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
				&& activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
						!= PackageManager.PERMISSION_GRANTED)
			activity.requestPermissions(
					new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
	}

	/** Starts or stops the service that keeps the application running. */
	static void setBackground(boolean enabled) {
		BackgroundService.setEnabled(context, enabled);
	}

	/** Stops the service until the application is started again. */
	static void stopService() {
		context.stopService(new Intent(context, BackgroundService.class));
	}

	static void show(String tag, String title, String body, boolean silent, byte[] icon,
			String account, long chat, long message) {
		// Tells the intents of the chats apart: extras do not count.
		Uri data = new Uri.Builder().scheme("paperplane-chat")
				.authority(account).appendPath(Long.toString(chat)).build();

		Intent open = new Intent(context, OpenChatActivity.class)
				.setData(data)
				.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
				.putExtra(EXTRA_ACCOUNT, account)
				.putExtra(EXTRA_CHAT, chat);
		int flags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;

		Notification.Builder builder = new Notification.Builder(
				context, silent ? CHANNEL_SILENT : CHANNEL_MESSAGES)
				.setSmallIcon(R.drawable.ic_notification)
				.setColor(0xFF3584E4)
				.setContentTitle(title)
				.setContentText(body)
				.setStyle(new Notification.BigTextStyle().bigText(body))
				.setCategory(Notification.CATEGORY_MESSAGE)
				.setVisibility(Notification.VISIBILITY_PRIVATE)
				.setShowWhen(true)
				.setAutoCancel(true)
				.setContentIntent(PendingIntent.getActivity(context, 0, open, flags));

		if (message != 0) {
			Intent read = new Intent(context, MarkReadReceiver.class)
					.setData(data)
					.putExtra(EXTRA_ACCOUNT, account)
					.putExtra(EXTRA_CHAT, chat)
					.putExtra(EXTRA_MESSAGE, message);
			builder.addAction(new Notification.Action.Builder(
					null, "Mark as read",
					PendingIntent.getBroadcast(context, 0, read, flags)).build());
		}

		Bitmap avatar = icon == null ? null : round(icon);
		if (avatar != null)
			builder.setLargeIcon(avatar);

		manager().notify(tag, CHAT_NOTIFICATION, builder.build());
	}

	static void withdraw(String tag) {
		manager().cancel(tag, CHAT_NOTIFICATION);
	}

	/** The image cut to a circle, as avatars are. */
	private static Bitmap round(byte[] image) {
		Bitmap bitmap = BitmapFactory.decodeByteArray(image, 0, image.length);
		if (bitmap == null) {
			Log.w(TAG, "Could not decode the avatar of a notification");
			return null;
		}
		int size = Math.min(bitmap.getWidth(), bitmap.getHeight());
		Bitmap rounded = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
		Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
		paint.setShader(new BitmapShader(bitmap, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP));
		new Canvas(rounded).drawCircle(size / 2f, size / 2f, size / 2f, paint);
		return rounded;
	}
}
