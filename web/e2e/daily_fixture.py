"""Create checked, offline USD-M files in a disposable browser-test workspace."""
import hashlib
import io
import json
import sqlite3
import sys
import zipfile
from datetime import datetime, timedelta, timezone
from pathlib import Path


def feed(*parts):
    data = json.dumps(parts, separators=(",", ":")).encode()
    return hashlib.sha256(data).hexdigest()


def archive(name, rows):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr(name + ".csv", "\n".join(rows) + "\n")
    data = out.getvalue()
    return hashlib.sha256(data).digest() + data


def seed(file, symbol):
    file.parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(file)
    db.execute("CREATE TABLE IF NOT EXISTS candle_chunks(feed TEXT NOT NULL, slot INTEGER NOT NULL, "
               "data BLOB NOT NULL,PRIMARY KEY(feed,slot)) WITHOUT ROWID")
    contract = symbol.replace("_", "")
    for index in range(8):
        day = datetime(2025, 2, 5, tzinfo=timezone.utc) + timedelta(days=index)
        first = int(day.timestamp())
        prices = ["open_time,open,high,low,close,volume,close_time"]
        minutes = [prices[0]]
        for i in range(1440):
            ms = (first + 60 * i) * 1000
            minutes.append(f"{ms},3000,3000.1,2990,3000,10,{ms+59999}")
        interest = ["create_time,symbol,sum_open_interest,sum_open_interest_value"]
        for i in range(288):
            at = day + timedelta(minutes=5*i)
            ms = int(at.timestamp()) * 1000
            price = 3000 + i % 7
            prices.append(f"{ms},{price},3010,2990,{price+1},10,{ms+299999}")
            interest.append(f"{at:%F %T},{contract},{3000+i},999999")
        for key, name, rows in [
            (feed("chart-um-daily-v1", symbol, 60), "1m", minutes),
            (feed("chart-um-daily-v1", symbol, 300), "5m", prices),
            (feed("um-oi-quantity-v1", contract), "metrics", interest),
        ]:
            data = archive(f"{contract}-{name}-{day:%F}", rows)
            db.execute("INSERT OR REPLACE INTO candle_chunks VALUES(?,?,?)", (key,first,data))
    db.commit()
    db.close()


if __name__ == "__main__":
    seed(Path(sys.argv[1]), sys.argv[2])
