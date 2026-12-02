(ns portable.class-values)

(prn [:classes Object java.lang.Object Class java.lang.Class
      Long java.lang.Long Boolean java.lang.Boolean String java.lang.String
      clojure.lang.IEditableCollection])

(defn matches [klass x]
  (let [pred clojure.core/instance?]
    (pred klass x)))

(prn [:scalars (matches Long 42) (matches Long false)
      (matches Boolean false) (matches Boolean 0)
      (matches String "hi") (matches String nil)
      (instance? Object nil) (instance? Object false)
      (instance? Class String) (instance? Class "String")])

(let [editable clojure.lang.IEditableCollection]
  (prn [:editable (matches editable {}) (matches editable {:a 1})
        (matches editable []) (matches editable [1])
        (matches editable nil) (matches editable '())
        (matches editable '(1)) (matches editable (seq [1]))]))

(let [is-nil clojure.core/nil?
      String :local]
  (prn [:nil (is-nil nil) (is-nil false) (is-nil [])])
  (prn [:shadow String java.lang.String]))

(defn compiled-class [x]
  (let [klass String]
    [klass (instance? klass x) (instance? java.lang.Object x)]))

(prn [:compiled (compiled-class "ok") (compiled-class nil)])
(prn [:text (str String) (str clojure.lang.IEditableCollection)])
(println Long clojure.lang.IEditableCollection)
