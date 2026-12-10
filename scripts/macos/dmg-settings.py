"""Finder layout for an already-built LANLink app; no installer runs on mount."""
from pathlib import Path

app = Path(defines["app"])
format = "UDZO"
files = [str(app)]
symlinks = {"Applications": "/Applications"}
icon_locations = {app.name: (174, 243), "Applications": (466, 243)}
background = defines["background"]
window_rect = ((160, 150), (640, 384))
icon_size = 96
text_size = 13
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
