#!/usr/bin/env python3
import importlib.util
import unittest
from pathlib import Path


SCRIPT = Path(__file__).with_name("check_ts_number_text.py")
SPEC = importlib.util.spec_from_file_location("check_ts_number_text", SCRIPT)
check_ts_number_text = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(check_ts_number_text)


class TsNumberTextAuditTests(unittest.TestCase):
    def test_corpus_generation_is_deterministic_and_unique(self) -> None:
        first = check_ts_number_text.corpus_bits(256)
        second = check_ts_number_text.corpus_bits(256)

        self.assertEqual(first, second)
        self.assertEqual(len(first), 256)
        self.assertEqual(len(set(first)), 256)

    def test_corpus_includes_high_risk_numeric_classes(self) -> None:
        categories = {
            check_ts_number_text.classify_bits(bits)
            for bits in check_ts_number_text.corpus_bits(2048)
        }

        self.assertIn("nan", categories)
        self.assertIn("infinite", categories)
        self.assertIn("subnormal", categories)
        self.assertIn("exponential_threshold", categories)
        self.assertIn("safe_integer_edge", categories)


if __name__ == "__main__":
    unittest.main()
