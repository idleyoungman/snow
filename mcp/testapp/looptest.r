#include "Dialogs.r"
#include "Processes.r"

/* An icon (ICON 257, icon number 1 of a menu item), which makes the item it is on taller */
data 'ICON' (257) {
	$"AAAAAAAA 55555555 AAAAAAAA 55555555"
	$"AAAAAAAA 55555555 AAAAAAAA 55555555"
	$"AAAAAAAA 55555555 AAAAAAAA 55555555"
	$"AAAAAAAA 55555555 AAAAAAAA 55555555"
	$"AAAAAAAA 55555555 AAAAAAAA 55555555"
	$"AAAAAAAA 55555555 AAAAAAAA 55555555"
	$"AAAAAAAA 55555555 AAAAAAAA 55555555"
	$"AAAAAAAA 55555555 AAAAAAAA 55555555"
};

/* The About alert */
resource 'ALRT' (129) {
	{ 60, 80, 160, 400 },
	129,
	{
		OK, visible, silent,
		OK, visible, silent,
		OK, visible, silent,
		OK, visible, silent
	},
	centerMainScreen
};

resource 'DITL' (129) {
	{
		{ 70, 230, 90, 310 },
		Button { enabled, "OK" };

		{ 10, 70, 60, 310 },
		StaticText { disabled, "LoopTest 1.0, a test application for the Snow MCP server" };
	}
};

/* Settings */
resource 'DLOG' (130) {
	{ 60, 60, 190, 340 },
	dBoxProc,
	visible,
	noGoAway,
	0,
	130,
	"",
	centerMainScreen
};

resource 'DITL' (130) {
	{
		{ 100, 190, 120, 270 },
		Button { enabled, "OK" };

		{ 100, 100, 120, 180 },
		Button { enabled, "Cancel" };

		{ 14, 10, 30, 60 },
		StaticText { disabled, "Name:" };

		{ 14, 66, 30, 270 },
		EditText { enabled, "" };

		{ 50, 10, 68, 270 },
		CheckBox { enabled, "Shout" };
	}
};

resource 'SIZE' (-1) {
	reserved,
	acceptSuspendResumeEvents,
	reserved,
	canBackground,
	doesActivateOnFGSwitch,
	backgroundAndForeground,
	dontGetFrontClicks,
	ignoreChildDiedEvents,
	is32BitCompatible,
	notHighLevelEventAware,
	onlyLocalHLEvents,
	notStationeryAware,
	dontUseTextEditServices,
	reserved,
	reserved,
	reserved,
	512 * 1024,
	512 * 1024
};
