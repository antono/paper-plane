package app.drey.paperplane;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** The "Mark as read" button of a notification. */
public class MarkReadReceiver extends BroadcastReceiver {
	@Override
	public void onReceive(Context context, Intent intent) {
		Bridge.onMarkRead(
				intent.getStringExtra(Bridge.EXTRA_ACCOUNT),
				intent.getLongExtra(Bridge.EXTRA_CHAT, 0),
				intent.getLongExtra(Bridge.EXTRA_MESSAGE, 0));
	}
}
