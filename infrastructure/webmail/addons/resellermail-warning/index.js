// Shows a notice above an email whose sender has the name of a protected person of the company,
// but not one of the addresses of that person. The mail server found that out and wrote the
// header X-Resellermail-Warning. Whoever writes this header himself only warns about himself.
function warned(email) {
  var headers = email.headers || {};
  for (var name in headers) {
    if (name.toLowerCase() === 'x-resellermail-warning') {
      var value = headers[name];
      return String(Array.isArray(value) ? value[0] : value).trim() === 'name';
    }
  }
  return false;
}
exports.hooks = {
  onReaderNotices: function (notices, context) {
    if (!context || !context.email || !warned(context.email)) return notices;
    return (notices || []).concat([{
      id: 'name', tone: 'danger', title: 'This may be a false name',
      text: 'The name is that of a person in your organisation, but the address is not theirs. Do not pay, and do not send passwords or files, before you have asked the person in another way.',
    }]);
  },
};
exports.activate = function activate() {};
