"""Validate built SEO artifacts for the configured root or subpath."""

from html.parser import HTMLParser
import os
from pathlib import Path
import re
import unittest
from urllib.parse import urljoin
from xml.etree import ElementTree


DIST = Path(__file__).resolve().parents[1] / "dist"
BASE = (os.environ.get("CORTEX_SITE_BASE") or "/").rstrip("/") + "/"
SITE = os.environ.get("CORTEX_SITE_URL")
ROUTES = ["", "rook/", "huginn/", "muninn/"]
SITEMAP_NS = {"s": "http://www.sitemaps.org/schemas/sitemap/0.9"}


def site_url(route):
    return urljoin(SITE, BASE + route) if SITE else BASE + route


class HeadMetadata(HTMLParser):
    def __init__(self):
        super().__init__()
        self.in_head = False
        self.canonicals = []
        self.sitemaps = []
        self.og_urls = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "head":
            self.in_head = True
        elif self.in_head and tag == "link" and attrs.get("rel") == "canonical":
            self.canonicals.append(attrs.get("href"))
        elif self.in_head and tag == "link" and attrs.get("rel") == "sitemap":
            self.sitemaps.append(attrs.get("href"))
        elif self.in_head and tag == "meta" and attrs.get("property") == "og:url":
            self.og_urls.append(attrs.get("content"))

    def handle_endtag(self, tag):
        if tag == "head":
            self.in_head = False


class SeoArtifactsTest(unittest.TestCase):
    def test_sitemap_and_page_metadata(self):
        for route in ROUTES:
            head = HeadMetadata()
            head.feed((DIST / route / "index.html").read_text(encoding="utf-8"))
            expected_canonical = [site_url(route)] if SITE else []
            self.assertEqual(head.canonicals, expected_canonical, route)
            self.assertEqual(head.og_urls, expected_canonical, route)
            self.assertEqual(head.sitemaps, [BASE + "sitemap-index.xml"] if SITE else [], route)
        if not SITE:
            self.assertFalse(list(DIST.glob("sitemap*.xml")))
            return
        index = ElementTree.parse(DIST / "sitemap-index.xml")
        self.assertEqual(index.getroot().tag, f"{{{SITEMAP_NS['s']}}}sitemapindex")
        self.assertEqual(
            [node.text for node in index.findall("s:sitemap/s:loc", SITEMAP_NS)],
            [site_url("sitemap-0.xml")],
        )
        sitemap = ElementTree.parse(DIST / "sitemap-0.xml")
        self.assertEqual(sitemap.getroot().tag, f"{{{SITEMAP_NS['s']}}}urlset")
        actual = [node.text for node in sitemap.findall("s:url/s:loc", SITEMAP_NS)]
        self.assertEqual(len(actual), len(set(actual)))
        self.assertEqual(set(actual), {site_url(route) for route in ROUTES})

    def test_plain_text_discovery_files(self):
        robots = (DIST / "robots.txt").read_text(encoding="utf-8")
        expected = f"User-agent: *\nAllow: {BASE}\n"
        if SITE:
            expected += f"Sitemap: {site_url('sitemap-index.xml')}\n"
        self.assertEqual(robots, expected)
        llms = (DIST / "llms.txt").read_text(encoding="utf-8")
        self.assertTrue(llms.startswith("# Cortex\n"))
        self.assertNotIn("<html", llms.lower())
        links = re.findall(r"\]\(([^)]+)\)", llms)
        self.assertEqual(len(links), len(set(links)))
        self.assertEqual(set(links), {site_url(route) for route in ROUTES})


if __name__ == "__main__":
    unittest.main()
