"""Execute the production claim SQL against SQLite, including concurrent claims."""
import concurrent.futures
from pathlib import Path
import re
import sqlite3
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[1]
SOURCE = (ROOT / 'src/invites.rs').read_text()
CLAIM_SQL = re.search(r'"(UPDATE invite_codes[^\"]+)"', SOURCE).group(1)


class InviteClaimTests(unittest.TestCase):
    def test_only_one_concurrent_claim_can_consume_the_last_use(self):
        with tempfile.TemporaryDirectory() as directory:
            path = str(Path(directory) / 'invites.sqlite')
            with sqlite3.connect(path) as db:
                db.executescript((ROOT / 'migrations/000_init.sql').read_text())
                db.execute("INSERT INTO invite_codes(code, max_uses) VALUES ('LAST', 1)")
            barrier = threading.Barrier(8)

            def claim(_):
                with sqlite3.connect(path, timeout=10) as db:
                    barrier.wait()
                    return db.execute(CLAIM_SQL, ('LAST',)).rowcount

            with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                changes = list(pool.map(claim, range(8)))
            self.assertEqual(sum(changes), 1)
            with sqlite3.connect(path) as db:
                self.assertEqual(db.execute('SELECT use_count FROM invite_codes').fetchone(), (1,))
                self.assertEqual(db.execute(CLAIM_SQL, ('MISSING',)).rowcount, 0)


if __name__ == '__main__':
    unittest.main()
