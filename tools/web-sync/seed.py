#!/usr/bin/env python3
"""seed.py <empty.sqlite> <timeframe> <script.pine> <name> <out.sqlite>: a database with one BTC chart
running one script, made from the app's own empty database (`empty.mjs` saves one)."""
import json
import shutil
import sqlite3
import sys

empty, timeframe, script, name, out = sys.argv[1:]
shutil.copy(empty, out)
indicators = dict(show_volume=True, show_rsi=False, show_ema=False, ema_period=20,
                  show_bollinger=False, show_trend_flips=False)
chart = dict(id=1, symbol="BTCUSDT", source="binance", y_zoom=1.0, indicators=indicators, log_scale=False,
             pine_instances=[dict(id=1, name=name, source=open(script).read(), visible=True)])
tab = dict(id=1, timeframe=timeframe, watchlist_visible=False, watchlist_shows_detail=True, charts=[chart],
           columns=[dict(id=1, chart_ids=[1])], focused=1, next_id=2,
           sync=dict(horizontal_position=True, horizontal_zoom=True), active_view=None)
db = sqlite3.connect(out)
db.execute("update tab set payload = ?", (json.dumps(tab),))
db.commit()
