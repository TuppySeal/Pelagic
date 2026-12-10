function (dry) {
  // Picture-in-picture for the video that is playing (else the biggest one). dry: only say whether there is one.
  // Resolves to 'none', 'found' (dry), 'opened', 'closed' or 'error:<why>'.
  var vids = Array.prototype.slice.call(document.querySelectorAll('video')).filter(function (v) {
    return v.readyState > 0 && !v.disablePictureInPicture;
  });
  if (!vids.length) return Promise.resolve('none');
  vids.sort(function (a, b) {
    return ((b.paused ? 0 : 1) - (a.paused ? 0 : 1)) || (b.videoWidth * b.videoHeight - a.videoWidth * a.videoHeight);
  });
  var v = vids[0];
  if (dry) return Promise.resolve('found');
  if (document.pictureInPictureElement) {
    return document.exitPictureInPicture().then(function () { return 'closed'; }, function (e) { return 'error:' + (e && e.message); });
  }
  if (!document.pictureInPictureEnabled) return Promise.resolve('error:unavailable');
  return v.requestPictureInPicture().then(function () { return 'opened'; }, function (e) { return 'error:' + (e && e.message); });
}
