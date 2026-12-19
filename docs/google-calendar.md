# Google Calendar

HelixNotes can show your tasks in Google Calendar and take in tasks that other tools create
there (an assistant that only knows Google Calendar, for example). The vault stays the only
source of truth, so there is nothing to merge and nothing to conflict with Syncthing or Git:

- **Publish, one way.** Every open task with a `due:` date becomes an event in a calendar
  called **HelixNotes**. The calendar is regenerated from the vault. Editing an event in
  Google does not change the task; the next sync puts the event back as the vault says.
- **Import, once.** Events added to a second calendar, **HelixNotes Inbox**, become tasks in
  the vault's task inbox note (`Inbox.md` by default) and are removed from that calendar. From then on
  they are ordinary tasks, and they come back to the **HelixNotes** calendar as published
  tasks.

Desktop only. Settings → Integrations → Google Calendar.

## Set up

1. In the [Google Cloud console](https://console.cloud.google.com/), create a project,
   enable the **Google Calendar API**, configure the OAuth consent screen (add yourself as a
   test user) and create an OAuth client of type **Desktop app**.
2. Paste the client ID and client secret in HelixNotes and choose **Connect to Google**.
   Approve the access in the browser.
3. Turn on **Publish tasks to Google Calendar**. The bridge is bound to the vault that is
   open at that moment and syncs every five minutes while HelixNotes runs (also in the tray).

Turn it on **on one computer only**. Each device keeps its own sign-in and its own list of
published events; two devices publishing the same vault would both work, but there is no
reason to pay for it twice.

HelixNotes asks Google for the `calendar.app.created` permission: it can create calendars and
manage the events in the calendars it created. It cannot read or change your other calendars.

## What is published

| Task | Event |
|---|---|
| `- [ ] Call Ana due:2026-12-20 #cal` | All-day event on 20 December |
| `- [ ] Call Ana due:2026-12-20T14:30 #cal` | 30-minute event at 14:30 local time |
| `repeat:weekly` | One event for the current occurrence, marked `↻`. Completing the task creates the next occurrence, which is published in its turn |
| Completed, or without `due:` | Not in the calendar |

**Only tasks with this tag** limits what leaves the vault. The default is `cal`: only tasks
tagged `#cal`, in the task line or in the note's tags, are published. Leave the field empty
to publish every task with a due date.

Events do not make you busy (they are created as "free") and carry the note's path in their
description.

## Tasks from assistants

Tell the assistant to create its tasks as events in the **HelixNotes Inbox** calendar. At the
next sync each event becomes a line in the task inbox:

```markdown
- [ ] Renew passport due:2026-12-24T09:15 #cal
```

- The event's title is the task text; its start is the `due:` date (with the time, unless it
  is an all-day event).
- A simple recurrence becomes `repeat:` (daily, weekly, monthly, yearly, every *n* of those,
  or Monday to Friday). Other recurrences are imported as a single task.
- The filter tag is added, so the task is published back to the **HelixNotes** calendar.
- The event's description, location and guests are not imported, and the event is deleted
  from the inbox calendar once the task is in the vault.

Since the assistant can read the **HelixNotes** calendar, it also sees the tasks you
published, which gives it the context of what you already have planned.

## Privacy

Published tasks are sent to Google: their text, their date and the path of their note.
Nothing else from the vault leaves the computer. Tasks of an SSH vault are never published.

The client secret, the sign-in and the list of published events are stored in
`google-calendar.json` next to the app configuration, readable only by your user. They are
not part of the vault and are not synced.

**Disconnect** revokes the sign-in. The two calendars and their events stay in Google;
delete the calendars there if you no longer want them. If you delete one while the bridge is
on, the next sync creates it again.
