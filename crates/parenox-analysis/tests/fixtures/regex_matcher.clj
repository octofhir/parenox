(ns regex-matcher
  (:require [clojure.string :as string]))

;; The parser loop from Clojure LSP.
(defn replace-incomplete-token [s invalid-str valid-str]
  (let [token-pattern (re-pattern (str invalid-str "(\\s|\\n|\\)|\\]|\\})"))
        matcher (re-matcher token-pattern s)]
    (loop [[_ divider] (re-find matcher)
           new-s s]
      (if divider
        (recur (re-find matcher)
               (string/replace-first new-s token-pattern (str valid-str divider)))
        new-s))))

(defn pattern-instead-of-matcher []
  (let [token-pattern (re-pattern (str "old" "(\\s|\\n|\\)|\\]|\\})"))]
    (re-find token-pattern)))

(defn nil-matcher [] (re-find nil))

(defn unknown-matcher {:t/sig '[t/any :-> t/any]} [matcher]
  (re-find matcher))

(defn good-matcher {:t/sig '[:-> t/any]} []
  (let [matcher (re-matcher #"old" "old old")]
    [(re-find matcher) (re-find matcher) (re-find matcher)]))

(defn shadowed-re-find []
  (let [re-find (fn [_] :local)]
    (re-find nil)))
