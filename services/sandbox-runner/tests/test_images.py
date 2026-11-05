import unittest

from app import images


class ImageUpdateAvailableTests(unittest.TestCase):
    def test_the_same_image_id_needs_no_restart(self):
        self.assertFalse(images.image_update_available("sha256:abc", "sha256:abc"))

    def test_a_different_image_id_needs_a_restart(self):
        self.assertTrue(images.image_update_available("sha256:old", "sha256:new"))

    def test_a_missing_current_id_is_unknown_not_outdated(self):
        self.assertFalse(images.image_update_available("sha256:abc", ""))

    def test_a_missing_running_id_is_unknown_not_outdated(self):
        self.assertFalse(images.image_update_available("", "sha256:abc"))

    def test_two_missing_ids_are_unknown_not_outdated(self):
        self.assertFalse(images.image_update_available("", ""))


if __name__ == "__main__":
    unittest.main()
